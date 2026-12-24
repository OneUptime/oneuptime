//! The CostOptimization check (Node's `CostOptimizationFixWatch`, #13211): a merged right-sizing
//! pull request (`FixCostOptimization`) watched in production.
//!
//! On the fix's first check the week before the merge is measured and kept
//! (`productionBaseline.costOptimization`): the workload's cost allocation and its CPU and memory
//! requests - or the cloud resource's daily cost - with its OOMKills, its CPU throttling and its
//! linked service's p99. Then the deploy that ships it is found like any fix's, and the same is
//! measured since, for [`decide_cost_optimization_verdict`] to weigh the savings against the
//! reliability guardrails. In the first day an OOMKill is looked for every hour, so a memory cut
//! too tight is regressed at once.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::statement::{ChParamType, ParamOptions, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    database_error, is_first_check_of_the_hour, since_deploy_window_start, text_column, to_iso,
    uuid_of, FixProductionVerifier, FollowedFix, VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::cost_verdict::{
    decide_cost_optimization_baseline, decide_cost_optimization_verdict, describe_cost_target,
    CostOptimizationBaselineKind, CostOptimizationMeasure, CostOptimizationVerdictInput,
    COST_OPTIMIZATION_FIX_THRESHOLDS, HOURS_IN_MONTH,
};
use crate::code_fix::fix_production::side_effect_guard::SideEffectGuardInput;
use crate::code_fix::fix_production::telemetry::{
    clickhouse_time, read_settings, FixTelemetryWindow,
};
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::AiError;

/// What a right-sizing fix measured before its merge (`CostOptimizationFixBaseline`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostOptimizationFixBaseline {
    pub kind: CostOptimizationBaselineKind,
    pub target_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubernetes_cluster_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_resource_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    pub expected_savings_percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_cpu_request_cores: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_memory_request_bytes: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_monthly_cost_usd: Option<f64>,
    pub cost_sample_count: f64,
    pub baseline_oom_kill_count: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_cpu_throttling_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_cpu_throttling_samples: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_p99_latency_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_latency_span_count: Option<f64>,
    pub from: String,
    pub to: String,
}

impl CostOptimizationFixBaseline {
    /// The baseline's figures, as the verdict weighs them.
    fn measure(&self) -> CostOptimizationMeasure {
        CostOptimizationMeasure {
            monthly_cost_usd: self.baseline_monthly_cost_usd,
            cpu_request_cores: self.baseline_cpu_request_cores,
            memory_request_bytes: self.baseline_memory_request_bytes,
            cost_sample_count: self.cost_sample_count,
            oom_kill_count: self.baseline_oom_kill_count,
            cpu_throttling_percent: self.baseline_cpu_throttling_percent,
            cpu_throttling_samples: self.baseline_cpu_throttling_samples,
            p99_latency_ms: self.baseline_p99_latency_ms,
            latency_span_count: self.baseline_latency_span_count,
        }
    }

    /// The target, as kept (`targetFromBaseline`).
    fn target(&self) -> CostTarget {
        CostTarget {
            kind: self.kind,
            target_name: self.target_name.clone(),
            kubernetes_cluster_id: uuid_of(self.kubernetes_cluster_id.as_deref()),
            cluster_name: non_empty(self.cluster_name.as_deref()),
            namespace: non_empty(self.namespace.as_deref()),
            controller_kind: non_empty(self.controller_kind.as_deref()),
            controller_name: non_empty(self.controller_name.as_deref()),
            container_name: non_empty(self.container_name.as_deref()),
            cloud_account_id: uuid_of(self.cloud_account_id.as_deref()),
            cloud_resource_id: uuid_of(self.cloud_resource_id.as_deref()),
            resource_id: non_empty(self.resource_id.as_deref()),
            service_id: uuid_of(self.service_id.as_deref()),
            service_name: non_empty(self.service_name.as_deref()),
            expected_savings_percent: self.expected_savings_percent,
        }
    }

    fn label(&self) -> String {
        describe_cost_target(
            &self.target_name,
            self.namespace.as_deref(),
            self.container_name.as_deref(),
        )
    }
}

/// What a right-sizing fix is measured on (`CostOptimizationTarget`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CostTarget {
    pub kind: CostOptimizationBaselineKind,
    pub target_name: String,
    pub kubernetes_cluster_id: Option<Uuid>,
    pub cluster_name: Option<String>,
    pub namespace: Option<String>,
    pub controller_kind: Option<String>,
    pub controller_name: Option<String>,
    pub container_name: Option<String>,
    pub cloud_account_id: Option<Uuid>,
    pub cloud_resource_id: Option<Uuid>,
    pub resource_id: Option<String>,
    pub service_id: Option<Uuid>,
    pub service_name: Option<String>,
    pub expected_savings_percent: f64,
}

/// A text, none when empty.
fn non_empty(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.is_empty()).map(str::to_string)
}

/// `readFixText(value, max).trim()`: a string's first `max` UTF-16 units, trimmed; empty for
/// anything else.
fn fix_text(value: Option<&Value>, max: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let units: Vec<u16> = text.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
        .trim_matches(crate::llm::is_js_white_space)
        .to_string()
}

/// A finite number, as `readPositiveFinite` (above zero) or `readNonNegativeFinite` reads it.
fn finite(value: Option<&Value>, positive: bool) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|number| {
        number.is_finite()
            && if positive {
                *number > 0.0
            } else {
                *number >= 0.0
            }
    })
}

/// The run's right-sizing context, as far as the check reads it
/// (`getCostOptimizationFixTaskContext`): refused - none - when it names no target kind, no
/// resource, no request, or no sizing recommendation.
#[derive(Debug, Clone, PartialEq)]
pub struct CostFixContext {
    pub cloud_resource: bool,
    pub resource_name: String,
    pub resource_id: String,
    pub kubernetes_cluster_id: String,
    pub cluster_name: String,
    pub namespace: String,
    pub controller_kind: String,
    pub controller_name: String,
    pub container_name: String,
    pub cloud_account_id: String,
    pub cloud_resource_id: String,
    pub service_id: String,
    pub service_name: String,
    /// The expected savings: the context's own, else from its cost and savings, else from its
    /// requests' cut (`estimateExpectedSavingsPercent`).
    pub expected_savings_percent: f64,
}

/// `getCostOptimizationFixTaskContext` with `estimateExpectedSavingsPercent`.
pub fn read_cost_fix_context(value: Option<&Value>) -> Option<CostFixContext> {
    let raw = value.and_then(Value::as_object)?;
    let cloud_resource = match raw.get("targetKind").and_then(Value::as_str) {
        Some("CloudResource") => true,
        Some("KubernetesWorkload") => false,
        _ => return None,
    };
    let resource_name = fix_text(raw.get("resourceName"), 300);
    let request = raw
        .get("request")
        .and_then(Value::as_str)
        .map(|request| request.encode_utf16().take(20_000).collect::<Vec<u16>>())
        .map(|units| String::from_utf16_lossy(&units))
        .unwrap_or_default();
    if resource_name.is_empty()
        || request
            .trim_matches(crate::llm::is_js_white_space)
            .is_empty()
    {
        return None;
    }
    let sizing = raw.get("sizing").and_then(Value::as_object)?;
    let current_cpu = finite(sizing.get("currentCpuCores"), true);
    let recommended_cpu = finite(sizing.get("recommendedCpuCores"), true);
    let current_memory = finite(sizing.get("currentMemoryBytes"), true);
    let recommended_memory = finite(sizing.get("recommendedMemoryBytes"), true);
    let recommended_instance = fix_text(sizing.get("recommendedInstanceType"), 120);
    if recommended_cpu.is_none() && recommended_memory.is_none() && recommended_instance.is_empty()
    {
        return None;
    }
    let text = |key: &str, max: usize| fix_text(raw.get(key), max);
    let expected = finite(raw.get("expectedSavingsPercent"), false).map(|pct| pct.min(100.0));
    let baseline_cost = finite(raw.get("baselineMonthlyCostUsd"), false);
    let savings = finite(raw.get("estimatedMonthlySavingsUsd"), false);
    let expected_savings_percent = match (expected, baseline_cost, savings) {
        (Some(expected), _, _) if expected > 0.0 => expected.min(100.0),
        (_, Some(cost), Some(saved)) if cost > 0.0 && saved > 0.0 => {
            (saved / cost * 100.0).min(100.0)
        }
        _ => {
            let mut ratios = Vec::new();
            if let (Some(current), Some(recommended)) = (current_cpu, recommended_cpu) {
                if recommended < current {
                    ratios.push((current - recommended) / current * 100.0);
                }
            }
            if let (Some(current), Some(recommended)) = (current_memory, recommended_memory) {
                if recommended < current {
                    ratios.push((current - recommended) / current * 100.0);
                }
            }
            if ratios.is_empty() {
                0.0
            } else {
                (ratios.iter().sum::<f64>() / ratios.len() as f64).min(100.0)
            }
        }
    };
    Some(CostFixContext {
        cloud_resource,
        resource_name,
        resource_id: text("resourceId", 500),
        kubernetes_cluster_id: text("kubernetesClusterId", 100),
        cluster_name: text("clusterName", 300),
        namespace: text("namespace", 300),
        controller_kind: text("controllerKind", 100),
        controller_name: text("controllerName", 300),
        container_name: text("containerName", 300),
        cloud_account_id: text("cloudAccountId", 100),
        cloud_resource_id: text("cloudResourceId", 100),
        service_id: text("serviceId", 100),
        service_name: text("serviceName", 300),
        expected_savings_percent,
    })
}

fn unverifiable(summary: &str) -> FixProductionVerdict {
    FixProductionVerdict::new(FixProductionStatus::Unverifiable, summary)
}

/// `Math.max(0, Math.round(readFiniteNumber(value)))`.
fn whole(row: Option<&Value>, key: &str) -> f64 {
    let value = row.map_or(0.0, |row| finite_of(row.get(key)));
    crate::code_fix::fix_production::verdict::js_round(value).max(0.0)
}

/// `readFiniteNumber`: a number or a numeric string, else 0.
fn finite_of(value: Option<&Value>) -> f64 {
    let parsed = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse().unwrap_or(0.0)
            }
        }
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => 0.0,
    };
    if parsed.is_finite() {
        parsed
    } else {
        0.0
    }
}

fn number_of(row: Option<&Value>, key: &str) -> f64 {
    row.map_or(0.0, |row| finite_of(row.get(key)))
}

impl FixProductionVerifier {
    /// A right-sizing fix's check (`CostOptimizationFixWatch.verify`).
    pub(super) async fn verify_cost_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let thresholds = COST_OPTIMIZATION_FIX_THRESHOLDS;
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<CostOptimizationFixBaseline> = fix.baseline("costOptimization");
        if baseline.is_none() {
            let target = match self.cost_target(fix).await? {
                Ok(target) => target,
                Err(verdict) => {
                    self.settle(fix, run, verdict, None).await?;
                    return Ok(());
                }
            };
            let from = merged_at - Duration::days(thresholds.baseline_days);
            let measured = self
                .measure_cost(fix.project_id, &target, from, merged_at, None)
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The pre-merge cost allocation baseline could not be read in the 14 days after the right-sizing PR merged, so realized savings cannot be verified.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = CostOptimizationFixBaseline {
                kind: target.kind,
                target_name: target.target_name.clone(),
                kubernetes_cluster_id: target.kubernetes_cluster_id.map(|id| id.to_string()),
                cluster_name: target.cluster_name.clone(),
                namespace: target.namespace.clone(),
                controller_kind: target.controller_kind.clone(),
                controller_name: target.controller_name.clone(),
                container_name: target.container_name.clone(),
                cloud_account_id: target.cloud_account_id.map(|id| id.to_string()),
                cloud_resource_id: target.cloud_resource_id.map(|id| id.to_string()),
                resource_id: target.resource_id.clone(),
                service_id: target.service_id.map(|id| id.to_string()),
                service_name: target.service_name.clone(),
                expected_savings_percent: target.expected_savings_percent,
                baseline_cpu_request_cores: measure.cpu_request_cores,
                baseline_memory_request_bytes: measure.memory_request_bytes,
                baseline_monthly_cost_usd: measure.monthly_cost_usd,
                cost_sample_count: measure.cost_sample_count,
                baseline_oom_kill_count: measure.oom_kill_count,
                baseline_cpu_throttling_percent: measure.cpu_throttling_percent,
                baseline_cpu_throttling_samples: measure.cpu_throttling_samples,
                baseline_p99_latency_ms: measure.p99_latency_ms,
                baseline_latency_span_count: measure.latency_span_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "costOptimization", json!(measured_baseline))
                .await?;
            if let Some(thin) = decide_cost_optimization_baseline(
                measured_baseline.kind,
                &measure,
                &measured_baseline.label(),
            ) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }
        let Some(baseline) = baseline else {
            return Ok(());
        };
        let service_id = uuid_of(baseline.service_id.as_deref());
        let Some(shipped) = self.await_deploy(fix, run, service_id, merged_at).await? else {
            return Ok(());
        };
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
        // Past the first day, measured about hourly: in between there is nothing new.
        if has_run_a_day
            && !shipped.is_new
            && !is_measure_due(
                watched,
                thresholds.min_watch_hours,
                thresholds.max_watch_days,
            )
        {
            return Ok(());
        }
        let target = baseline.target();
        let mut since_deploy = None;
        if has_run_a_day {
            let measured: Result<CostOptimizationMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, service_id, &shipped, run.now)
                    .await?;
                self.measure_cost(
                    fix.project_id,
                    &target,
                    since_deploy_window_start(&shipped, version.as_deref()),
                    run.now,
                    version,
                )
                .await
            }
            .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "Post-deploy cost and reliability metrics could not be read before the watch ended, so realized savings cannot be verified.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        } else if watched > 0 && is_first_check_of_the_hour(run.now) {
            // In the first day an OOMKill is looked for hourly, past the rollout grace: a memory
            // cut too tight regresses at once rather than after a day.
            let early = self
                .measure_oom_kills_safe(
                    fix.project_id,
                    &target,
                    since_deploy_window_start(&shipped, None),
                    run.now,
                )
                .await;
            if early > 0.0 {
                since_deploy = Some(CostOptimizationMeasure {
                    oom_kill_count: early,
                    ..CostOptimizationMeasure::default()
                });
            }
        }
        let baseline_measure = baseline.measure();
        let target_verdict = decide_cost_optimization_verdict(&CostOptimizationVerdictInput {
            kind: baseline.kind,
            deployed_at: shipped.deployed_at,
            now: run.now,
            baseline: &baseline_measure,
            since_deploy: since_deploy.as_ref(),
            expected_savings_percent: baseline.expected_savings_percent,
            deploy_label: &shipped.label(),
            target_label: &baseline.label(),
        });
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target_verdict,
                project_id: fix.project_id,
                service_id,
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await
            .verdict;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;
        Ok(())
    }

    /// What the right-sizing fix measures, or the verdict that it cannot be measured
    /// (`readTarget`).
    async fn cost_target(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<CostTarget, FixProductionVerdict>, AiError> {
        let Some(run) = self.read_run(fix).await? else {
            return Ok(Err(unverifiable(
                "The task that opened this right-sizing PR no longer exists, so its target resource cannot be verified.",
            )));
        };
        let Some(context) = read_cost_fix_context(
            run.task_context
                .as_ref()
                .and_then(|context| context.get("costOptimizationFix")),
        ) else {
            return Ok(Err(unverifiable(
                "The task that opened this right-sizing PR carries no cost optimization target context, so realized savings cannot be verified.",
            )));
        };
        let kind = if context.cloud_resource {
            CostOptimizationBaselineKind::CloudResource
        } else {
            CostOptimizationBaselineKind::KubernetesWorkload
        };
        let mut service_id = uuid_of(Some(&context.service_id));
        let mut service_name = non_empty(Some(&context.service_name));
        if let (None, Some(name)) = (service_id, service_name.clone()) {
            let row = sqlx::query(
                r#"SELECT "_id", "name" FROM "Service"
                   WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC LIMIT 1"#,
            )
            .bind(fix.project_id)
            .bind(&name)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
            if let Some(row) = row {
                service_id =
                    sqlx::Row::try_get::<Option<Uuid>, _>(&row, "_id").map_err(database_error)?;
                if service_id.is_some() {
                    service_name = text_column(&row, "name").or(service_name);
                }
            }
        }
        if kind == CostOptimizationBaselineKind::KubernetesWorkload
            && context.controller_name.is_empty()
            && context.namespace.is_empty()
            && context.resource_name.is_empty()
        {
            return Ok(Err(unverifiable(
                "The Kubernetes right-sizing task names no workload or namespace to verify in production.",
            )));
        }
        if kind == CostOptimizationBaselineKind::CloudResource
            && context.resource_id.is_empty()
            && context.cloud_account_id.is_empty()
        {
            return Ok(Err(unverifiable(
                "The cloud right-sizing task names no cloud resource or account to verify in production.",
            )));
        }
        Ok(Ok(CostTarget {
            kind,
            target_name: if context.controller_name.is_empty() {
                context.resource_name.clone()
            } else {
                context.controller_name.clone()
            },
            kubernetes_cluster_id: uuid_of(Some(&context.kubernetes_cluster_id)),
            cluster_name: non_empty(Some(&context.cluster_name)),
            namespace: non_empty(Some(&context.namespace)),
            controller_kind: non_empty(Some(&context.controller_kind)),
            controller_name: non_empty(Some(&context.controller_name)),
            container_name: non_empty(Some(&context.container_name)),
            cloud_account_id: uuid_of(Some(&context.cloud_account_id)),
            cloud_resource_id: uuid_of(Some(&context.cloud_resource_id)),
            resource_id: non_empty(Some(&context.resource_id)),
            service_id,
            service_name,
            expected_savings_percent: context.expected_savings_percent,
        }))
    }

    async fn cost_rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_rows::<Value>(statement, &read_settings())
            .await
            .map_err(|error| error.to_string())
    }

    /// Cost or allocation (required) with the reliability guardrails' readings over one window
    /// (`measureWindow`): a guardrail's reading that fails is left out, never a failed check.
    async fn measure_cost(
        &self,
        project_id: Uuid,
        target: &CostTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        version: Option<String>,
    ) -> Result<CostOptimizationMeasure, String> {
        if to <= from {
            return Ok(CostOptimizationMeasure::default());
        }
        let (allocation, oom_kills, throttling, latency) = tokio::join!(
            self.measure_allocation_and_cost(project_id, target, from, to),
            self.measure_oom_kills_safe(project_id, target, from, to),
            self.measure_cpu_throttling_safe(project_id, target, from, to),
            self.measure_p99_safe(project_id, target, from, to, version),
        );
        let allocation = allocation?;
        let latency = latency.filter(|latency| latency.span_count > 0);
        Ok(CostOptimizationMeasure {
            monthly_cost_usd: allocation.monthly_cost_usd,
            cpu_request_cores: allocation.cpu_request_cores,
            memory_request_bytes: allocation.memory_request_bytes,
            cost_sample_count: allocation.cost_sample_count,
            oom_kill_count: oom_kills,
            cpu_throttling_percent: throttling.map(|(percent, _)| percent),
            cpu_throttling_samples: throttling.map(|(_, samples)| samples),
            p99_latency_ms: latency.map(|latency| latency.p99_ms),
            latency_span_count: latency.map(|latency| latency.span_count as f64),
        })
    }

    /// The workload's allocation, or the cloud resource's cost (`measureAllocationAndCost`).
    async fn measure_allocation_and_cost(
        &self,
        project_id: Uuid,
        target: &CostTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<CostOptimizationMeasure, String> {
        if target.kind == CostOptimizationBaselineKind::CloudResource {
            return self.measure_cloud_cost(project_id, target, from, to).await;
        }
        let rows = self
            .cost_rows(&kubernetes_allocation_statement(
                project_id, target, from, to,
            ))
            .await?;
        let row = rows.first();
        let sample_count = whole(row, "sampleCnt");
        if sample_count == 0.0 {
            return Ok(CostOptimizationMeasure::default());
        }
        let cpu = number_of(row, "avgCpuReq");
        let ram = number_of(row, "avgRamReq");
        let compute = number_of(row, "computeCost");
        let total = number_of(row, "sumTotalCost");
        let raw_cost = if compute > 0.0 { compute } else { total };
        let window_hours = ((to - from).num_milliseconds() as f64 / HOUR_IN_MS as f64).max(1.0);
        Ok(CostOptimizationMeasure {
            cost_sample_count: sample_count,
            cpu_request_cores: (cpu > 0.0).then_some(cpu),
            memory_request_bytes: (ram > 0.0).then_some(ram),
            monthly_cost_usd: (raw_cost > 0.0).then_some(raw_cost * HOURS_IN_MONTH / window_hours),
            ..CostOptimizationMeasure::default()
        })
    }

    /// A cloud resource's daily cost, projected over a month (`measureCloudResourceCost`).
    async fn measure_cloud_cost(
        &self,
        project_id: Uuid,
        target: &CostTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<CostOptimizationMeasure, String> {
        let rows = self
            .cost_rows(&cloud_cost_statement(project_id, target, from, to))
            .await?;
        let row = rows.first();
        let days = whole(row, "dayCnt");
        let sum = number_of(row, "sumCost");
        if days == 0.0 {
            return Ok(CostOptimizationMeasure::default());
        }
        Ok(CostOptimizationMeasure {
            cost_sample_count: days,
            monthly_cost_usd: (sum > 0.0).then_some(sum / days * (HOURS_IN_MONTH / 24.0)),
            ..CostOptimizationMeasure::default()
        })
    }

    /// The window's OOMKills: the larger of the containers' OOM metrics and the logs saying
    /// "OOMKilled" (`measureOomKillCount`); none when the read fails.
    async fn measure_oom_kills_safe(
        &self,
        project_id: Uuid,
        target: &CostTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> f64 {
        match self.measure_oom_kills(project_id, target, from, to).await {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!(target = %target.target_name, %error, "could not read OOMKill telemetry");
                0.0
            }
        }
    }

    async fn measure_oom_kills(
        &self,
        project_id: Uuid,
        target: &CostTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<f64, String> {
        let is_workload = target.kind == CostOptimizationBaselineKind::KubernetesWorkload;
        if !is_workload && target.service_id.is_none() {
            return Ok(0.0);
        }
        let mut metric_ooms = 0.0;
        if is_workload {
            let rows = self
                .cost_rows(&oom_metric_statement(project_id, target, from, to))
                .await?;
            metric_ooms = whole(rows.first(), "oomTotal");
        }
        let rows = self
            .cost_rows(&oom_log_statement(project_id, target, from, to))
            .await?;
        Ok(metric_ooms.max(whole(rows.first(), "oomLogs")))
    }

    /// The share (0-100) of CFS periods throttled and its samples (`measureCpuThrottling`): by
    /// the throttled ratio when reported, else by the periods; none when neither is, or the read
    /// fails.
    async fn measure_cpu_throttling_safe(
        &self,
        project_id: Uuid,
        target: &CostTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Option<(f64, f64)> {
        if target.kind != CostOptimizationBaselineKind::KubernetesWorkload {
            return None;
        }
        let rows = match self
            .cost_rows(&cpu_throttling_statement(project_id, target, from, to))
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(target = %target.target_name, %error, "could not read CPU throttling telemetry");
                return None;
            }
        };
        let row = rows.first();
        let ratio_samples =
            crate::code_fix::fix_production::verdict::js_round(number_of(row, "ratioSamples"));
        if ratio_samples > 0.0 {
            let ratio = number_of(row, "avgRatio");
            let percent = if ratio <= 1.0 { ratio * 100.0 } else { ratio };
            return Some((percent.clamp(0.0, 100.0), ratio_samples));
        }
        let period_samples =
            crate::code_fix::fix_production::verdict::js_round(number_of(row, "periodSamples"));
        let total = number_of(row, "totalPeriods");
        let throttled = number_of(row, "throttledPeriods");
        (period_samples > 0.0 && total > 0.0).then(|| {
            (
                (throttled / total * 100.0).clamp(0.0, 100.0),
                period_samples,
            )
        })
    }

    /// The linked service's p99 (`measureP99LatencySafe`); none without a service, or when the
    /// read fails.
    async fn measure_p99_safe(
        &self,
        project_id: Uuid,
        target: &CostTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        version: Option<String>,
    ) -> Option<crate::code_fix::fix_production::performance_verdict::PerformanceMeasure> {
        let service_id = target.service_id?;
        let window = FixTelemetryWindow {
            project_id,
            service_id: Some(service_id),
            from,
            to,
            version,
        };
        match self.telemetry.measure_latency(&window, None).await {
            Ok(measure) => Some(measure),
            Err(error) => {
                tracing::warn!(%service_id, %error, "could not read p99 latency");
                None
            }
        }
    }
}

fn push_time_window(
    statement: &mut Statement,
    column: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) {
    statement
        .push_sql(&format!(" AND {column} >= "))
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(&format!(" AND {column} <= "))
        .push_param(ChParamType::DateTime64, clickhouse_time(to));
}

fn push_text_equals(statement: &mut Statement, column: &str, value: &str) {
    statement
        .push_sql(&format!(" AND {column} = "))
        .push_text_param(value, ParamOptions::plain());
}

/// `buildKubernetesAllocationStatement`.
pub(super) fn kubernetes_allocation_statement(
    project_id: Uuid,
    target: &CostTarget,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT countIf(NOT isCostAdjustment) AS sampleCnt, avgIf(cpuCoreRequestAverage, NOT isCostAdjustment) AS avgCpuReq, avgIf(ramBytesRequestAverage, NOT isCostAdjustment) AS avgRamReq, sum(cpuCost + ramCost) AS computeCost, sum(totalCost) AS sumTotalCost FROM KubernetesCostAllocationV1 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    push_time_window(&mut statement, "windowStart", from, to);
    statement.push_sql(" AND retentionDate >= now()");
    if let Some(cluster_id) = target.kubernetes_cluster_id {
        push_text_equals(
            &mut statement,
            "kubernetesClusterId",
            &cluster_id.to_string(),
        );
    } else if let Some(cluster) = &target.cluster_name {
        push_text_equals(&mut statement, "clusterName", cluster);
    }
    if let Some(namespace) = &target.namespace {
        push_text_equals(&mut statement, "namespace", namespace);
    }
    if let Some(controller) = &target.controller_name {
        push_text_equals(&mut statement, "controllerName", controller);
    }
    if let Some(container) = &target.container_name {
        push_text_equals(&mut statement, "containerName", container);
    }
    statement
}

/// `buildCloudCostStatement`.
pub(super) fn cloud_cost_statement(
    project_id: Uuid,
    target: &CostTarget,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT uniqExact(day) AS dayCnt, sum(if(costInUsd > 0, costInUsd, cost)) AS sumCost FROM CloudCostV1 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    push_time_window(&mut statement, "day", from, to);
    if let Some(account) = target.cloud_account_id {
        push_text_equals(&mut statement, "cloudAccountId", &account.to_string());
    }
    if let Some(resource) = &target.resource_id {
        push_text_equals(&mut statement, "resourceId", resource);
    }
    statement
}

/// `appendKubernetesMetricFilters`: the workload's cluster, namespace, container and
/// controller, as its metrics' resource attributes name them.
fn push_kubernetes_metric_filters(statement: &mut Statement, target: &CostTarget) {
    for (key, value) in [
        ("resource.k8s.cluster.name", &target.cluster_name),
        ("resource.k8s.namespace.name", &target.namespace),
        ("resource.k8s.container.name", &target.container_name),
    ] {
        if let Some(value) = value {
            statement
                .push_sql(&format!(" AND attributes['{key}'] = "))
                .push_text_param(value, ParamOptions::plain());
        }
    }
    if let Some(controller) = &target.controller_name {
        statement.push_sql(" AND (attributes['resource.k8s.deployment.name'] = ");
        statement.push_text_param(controller, ParamOptions::plain());
        statement.push_sql(" OR attributes['resource.k8s.statefulset.name'] = ");
        statement.push_text_param(controller, ParamOptions::plain());
        statement.push_sql(" OR attributes['resource.k8s.daemonset.name'] = ");
        statement.push_text_param(controller, ParamOptions::plain());
        statement.push_sql(" OR startsWith(attributes['resource.k8s.pod.name'], ");
        statement.push_text_param(controller, ParamOptions::plain());
        statement.push_sql("))");
    }
}

/// `buildOomMetricStatement`.
pub(super) fn oom_metric_statement(
    project_id: Uuid,
    target: &CostTarget,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT sum(if(value > 0, value, 0)) AS oomTotal, count() AS cnt FROM MetricItemV3 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    push_time_window(&mut statement, "time", from, to);
    statement.push_sql(
        " AND retentionDate >= now() AND name IN ('container_oom_events_total', 'k8s.container.oom_kills')",
    );
    push_kubernetes_metric_filters(&mut statement, target);
    statement
}

/// `buildOomLogStatement`.
pub(super) fn oom_log_statement(
    project_id: Uuid,
    target: &CostTarget,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let mut statement =
        Statement::from_sql("SELECT count() AS oomLogs FROM LogItemV3 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    push_time_window(&mut statement, "time", from, to);
    statement
        .push_sql(" AND retentionDate >= now() AND position(ifNull(body, ''), 'OOMKilled') > 0");
    if let Some(service_id) = target.service_id {
        push_text_equals(&mut statement, "primaryEntityId", &service_id.to_string());
    }
    if let Some(namespace) = &target.namespace {
        statement
            .push_sql(" AND attributes['resource.k8s.namespace.name'] = ")
            .push_text_param(namespace, ParamOptions::plain());
    }
    if let Some(container) = &target.container_name {
        statement
            .push_sql(" AND attributes['resource.k8s.container.name'] = ")
            .push_text_param(container, ParamOptions::plain());
    } else if let Some(controller) = &target.controller_name {
        statement
            .push_sql(" AND position(ifNull(body, ''), ")
            .push_text_param(controller, ParamOptions::plain())
            .push_sql(") > 0");
    }
    statement
}

/// `buildCpuThrottlingStatement`.
pub(super) fn cpu_throttling_statement(
    project_id: Uuid,
    target: &CostTarget,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT sumIf(if(value > 0, value, 0), name = 'container_cpu_cfs_throttled_periods_total') AS throttledPeriods, sumIf(if(value > 0, value, 0), name = 'container_cpu_cfs_periods_total') AS totalPeriods, countIf(name = 'container_cpu_cfs_periods_total') AS periodSamples, avgIf(value, name = 'k8s.container.cpu.throttled_ratio') AS avgRatio, countIf(name = 'k8s.container.cpu.throttled_ratio') AS ratioSamples FROM MetricItemV3 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    push_time_window(&mut statement, "time", from, to);
    statement.push_sql(
        " AND retentionDate >= now() AND name IN ('container_cpu_cfs_throttled_periods_total', 'container_cpu_cfs_periods_total', 'k8s.container.cpu.throttled_ratio')",
    );
    push_kubernetes_metric_filters(&mut statement, target);
    statement
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(extra: Value) -> Value {
        let mut context = json!({
            "targetKind": "KubernetesWorkload",
            "resourceName": "checkout-api",
            "request": "Right-size checkout-api",
            "sizing": { "currentCpuCores": 2, "recommendedCpuCores": 1, "currentMemoryBytes": 4096, "recommendedMemoryBytes": 1024 },
        });
        if let (Some(context), Some(extra)) = (context.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                context.insert(key.clone(), value.clone());
            }
        }
        context
    }

    #[test]
    fn a_context_without_a_kind_a_resource_a_request_or_a_recommendation_is_none() {
        assert!(read_cost_fix_context(Some(&context(json!({})))).is_some());
        assert!(
            read_cost_fix_context(Some(&context(json!({ "targetKind": "Database" })))).is_none()
        );
        assert!(read_cost_fix_context(Some(&context(json!({ "resourceName": "  " })))).is_none());
        assert!(read_cost_fix_context(Some(&context(json!({ "request": " " })))).is_none());
        assert!(read_cost_fix_context(Some(&context(
            json!({ "sizing": { "currentCpuCores": 2 } })
        )))
        .is_none());
        assert!(read_cost_fix_context(Some(&json!("x"))).is_none());
        assert!(read_cost_fix_context(None).is_none());
    }

    #[test]
    fn the_expected_savings_are_the_contexts_else_its_costs_else_its_requests_cut() {
        let expected = |extra: Value| {
            read_cost_fix_context(Some(&context(extra)))
                .map(|context| context.expected_savings_percent)
        };
        assert_eq!(
            expected(json!({ "expectedSavingsPercent": 140 })),
            Some(100.0)
        );
        assert_eq!(
            expected(json!({ "expectedSavingsPercent": 30 })),
            Some(30.0)
        );
        assert_eq!(
            expected(json!({ "baselineMonthlyCostUsd": 400, "estimatedMonthlySavingsUsd": 100 })),
            Some(25.0)
        );
        // CPU 2 -> 1 is 50% and memory 4096 -> 1024 is 75%: their mean.
        assert_eq!(expected(json!({})), Some(62.5));
        assert_eq!(
            expected(json!({ "sizing": { "recommendedInstanceType": "m5.large" } })),
            Some(0.0)
        );
    }

    #[test]
    fn a_workloads_allocation_is_read_by_its_coordinates_only() {
        let target = CostTarget {
            kind: CostOptimizationBaselineKind::KubernetesWorkload,
            target_name: "checkout-api".to_string(),
            kubernetes_cluster_id: None,
            cluster_name: Some("prod".to_string()),
            namespace: Some("shop".to_string()),
            controller_kind: None,
            controller_name: Some("checkout-api".to_string()),
            container_name: None,
            cloud_account_id: None,
            cloud_resource_id: None,
            resource_id: None,
            service_id: None,
            service_name: None,
            expected_savings_percent: 0.0,
        };
        let at = Utc::now();
        let sql = kubernetes_allocation_statement(Uuid::nil(), &target, at, at).sql;
        assert!(sql.contains(" AND clusterName = "), "{sql}");
        assert!(sql.contains(" AND namespace = "), "{sql}");
        assert!(sql.contains(" AND controllerName = "), "{sql}");
        assert!(!sql.contains("containerName"), "{sql}");
        let throttling = cpu_throttling_statement(Uuid::nil(), &target, at, at).sql;
        assert!(
            throttling.contains("startsWith(attributes['resource.k8s.pod.name'], "),
            "{throttling}"
        );
    }
}

#[cfg(test)]
#[path = "cost_fix_tests.rs"]
mod coverage_tests;
