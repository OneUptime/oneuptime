//! The RumUx check (Node's `RumUxFixWatch`, #13208): a merged frontend UX fix - of a
//! `RumFrustrationSpike`, a `RumWebVitalsRegression` or a `ProductFunnelDrop` insight, or a
//! `FixRumUx` task - watched in production.
//!
//! What it measures is read once, on the fix's first check - from the insight that opened it, or
//! the task's `rumUxFix` context - and kept with its reading over the day before the merge
//! (`productionBaseline.rumUx`): frustration events per session on the route, the p75 of the Web
//! Vital, or the funnel step's conversion. Then the deploy that ships it is found like any fix's,
//! and once it has run a day (about hourly after) the deployed fix's users are measured the same
//! way - in the deploy's version only when the app reports it - for [`decide_rum_ux_verdict`] to
//! decide. A verified fix resolves its insight; a regressed one reopens it.
//!
//! A funnel fix of a saved funnel is measured as its Funnels page reads it
//! ([`crate::insight_scan::funnel_read`]), its people given the funnel's window - at most an
//! hour - to finish it inside the window measured; one of an inferred step transition, or whose
//! saved funnel is gone, by the sessions that went straight from one step to the next.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{ChParamType, QuerySettings, Statement, TimeoutOverflowMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    since_deploy_window_start, to_iso, uuid_of, FixProductionVerifier, FollowedFix, VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::rum_ux_verdict::{
    decide_rum_ux_baseline, decide_rum_ux_verdict, describe_rum_ux_subject, RumUxFixKind,
    RumUxMeasure, RumUxSubjectNames, RumUxVerdictInput, RUM_UX_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::side_effect_guard::SideEffectGuardInput;
use crate::code_fix::fix_production::telemetry::{clickhouse_time, FIX_TELEMETRY_READ_SECONDS};
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::insight_scan::funnel_read::{
    read_funnel, FunnelDefinition, FunnelRead, EVENT_KIND_CUSTOM, EVENT_KIND_PAGE,
};
use crate::insight_scan::product_funnel::{
    PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS, PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION,
};
use crate::insight_scan::rum_ux::{
    normalize_rum_route_for_fingerprint, product_analytics_page_of_url_sql, read_non_negative_int,
    read_optional_finite_number, read_trimmed_string, PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL,
};
use crate::insight_scan::rum_web_vitals::CoreWebVital;
use crate::AiError;

/// The most routes a frustration reading reads (`MAX_FRUSTRATION_ROUTES_READ`).
const MAX_FRUSTRATION_ROUTES_READ: u64 = 500;

/// The route a Web Vital is reported under, else its URL template (`WebVitalRouteAttributeKeys`).
const PRIMARY_ROUTE_ATTRIBUTE: &str = "app.route";
const FALLBACK_ROUTE_ATTRIBUTE: &str = "url.template";

/// Every read here stops, with an error, at the fix checks' time limit
/// (`getStrictQuerySettings`).
fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(FIX_TELEMETRY_READ_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// What a RUM UX fix measured before its merge (`RumUxFixBaseline`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RumUxFixBaseline {
    pub kind: RumUxFixKind,
    pub rum_application_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rum_application_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dominant_signal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_or_signal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vital_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vital_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_view_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funnel_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funnel_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_index: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_step_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_step_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_step_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_step_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_frustration_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_p75: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_conversion_rate_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_healthy_conversion_rate_percent: Option<f64>,
    pub baseline_sample_count: f64,
    pub from: String,
    pub to: String,
}

impl RumUxFixBaseline {
    /// The reading before the merge of its kind (`baselineValueOf`).
    fn baseline_value(&self) -> f64 {
        match self.kind {
            RumUxFixKind::Frustration => self.baseline_frustration_rate,
            RumUxFixKind::WebVitals => self.baseline_p75,
            RumUxFixKind::Funnel => self.baseline_conversion_rate_percent,
        }
        .unwrap_or(0.0)
    }

    fn vital(&self) -> Option<CoreWebVital> {
        vital_of(self.vital_key.as_deref())
    }

    fn subject(&self) -> String {
        describe_rum_ux_subject(
            self.kind,
            &RumUxSubjectNames {
                rum_application_name: self.rum_application_name.as_deref(),
                route: self.route.as_deref(),
                vital: self.vital(),
                vital_name: self.vital_name.as_deref(),
                funnel_name: self.funnel_name.as_deref(),
                from_step_name: self.from_step_name.as_deref(),
                to_step_name: self.to_step_name.as_deref(),
            },
        )
    }

    fn reading(&self) -> RumUxReading<'_> {
        RumUxReading {
            kind: self.kind,
            route: self.route.as_deref(),
            vital: self.vital(),
            vital_name: self.vital_name.as_deref(),
            saved_view_id: self.saved_view_id.as_deref(),
            step_index: self.step_index,
            from_step_kind: self.from_step_kind.as_deref(),
            from_step_name: self.from_step_name.as_deref(),
            to_step_kind: self.to_step_kind.as_deref(),
            to_step_name: self.to_step_name.as_deref(),
        }
    }
}

/// `lcp`, `inp` or `cls` as a vital (`isCoreWebVitalKey`).
fn vital_of(key: Option<&str>) -> Option<CoreWebVital> {
    match key? {
        "lcp" => Some(CoreWebVital::Lcp),
        "inp" => Some(CoreWebVital::Inp),
        "cls" => Some(CoreWebVital::Cls),
        _ => None,
    }
}

/// What a RUM UX fix measures (`RumUxTarget`).
#[derive(Debug, Clone, Default)]
struct RumUxTarget {
    rum_application_name: Option<String>,
    insight_id: Option<Uuid>,
    route: Option<String>,
    dominant_signal: Option<String>,
    element_or_signal: Option<String>,
    vital: Option<CoreWebVital>,
    vital_name: Option<String>,
    saved_view_id: Option<String>,
    funnel_name: Option<String>,
    funnel_source: Option<String>,
    step_index: Option<f64>,
    from_step_kind: Option<String>,
    from_step_name: Option<String>,
    to_step_kind: Option<String>,
    to_step_name: Option<String>,
    prior_healthy_conversion_rate_percent: Option<f64>,
}

/// What a window of a fix's users is measured by (`measureWindow`'s data).
#[derive(Debug, Clone, Copy)]
struct RumUxReading<'a> {
    kind: RumUxFixKind,
    route: Option<&'a str>,
    vital: Option<CoreWebVital>,
    vital_name: Option<&'a str>,
    saved_view_id: Option<&'a str>,
    step_index: Option<f64>,
    from_step_kind: Option<&'a str>,
    from_step_name: Option<&'a str>,
    to_step_kind: Option<&'a str>,
    to_step_name: Option<&'a str>,
}

/// A text, none when empty once trimmed.
fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// The RUM UX target an insight names (`targetFromInsight`): its kind's evidence, with a valid
/// app.
fn target_from_insight(
    insight_type: &str,
    insight_id: Uuid,
    evidence: Option<&Value>,
) -> Option<(RumUxFixKind, Uuid, RumUxTarget)> {
    let (kind, key) = match insight_type {
        "RumFrustrationSpike" => (RumUxFixKind::Frustration, "rumFrustration"),
        "RumWebVitalsRegression" => (RumUxFixKind::WebVitals, "rumWebVitals"),
        "ProductFunnelDrop" => (RumUxFixKind::Funnel, "productFunnel"),
        _ => return None,
    };
    let evidence = evidence?.get(key)?.as_object()?;
    let field = |name: &str| text(evidence.get(name));
    let app_id = uuid_of(field("rumApplicationId").as_deref())?;
    let mut target = RumUxTarget {
        rum_application_name: field("rumApplicationName"),
        insight_id: Some(insight_id),
        ..RumUxTarget::default()
    };
    match kind {
        RumUxFixKind::Frustration => {
            target.route = field("route");
            target.dominant_signal = field("dominantSignal");
            target.element_or_signal = field("elementOrSignal");
        }
        RumUxFixKind::WebVitals => {
            target.vital = Some(vital_of(field("vitalKey").as_deref())?);
            target.route = field("route");
            target.vital_name = field("metricName");
        }
        RumUxFixKind::Funnel => {
            target.saved_view_id = field("savedViewId");
            target.funnel_name = field("funnelName");
            target.funnel_source = field("funnelSource");
            target.step_index = number(evidence.get("stepIndex"));
            target.from_step_kind = field("fromStepKind");
            target.from_step_name = field("fromStepName");
            target.to_step_kind = field("toStepKind");
            target.to_step_name = field("toStepName");
            target.prior_healthy_conversion_rate_percent =
                number(evidence.get("baselineConversionRatePercent"));
        }
    }
    Some((kind, app_id, target))
}

/// The RUM UX target a `FixRumUx` task's context names (`getRumUxFixTaskContext` and
/// `targetFromTaskContext`): a valid kind and app, and the evidence its kind needs.
fn target_from_task_context(
    context: Option<&Value>,
    triggered_by_insight: Option<Uuid>,
) -> Option<(RumUxFixKind, Uuid, RumUxTarget)> {
    let context = context?.as_object()?;
    let kind = RumUxFixKind::parse(context.get("kind")?.as_str()?)?;
    let app_id = uuid_of(text(context.get("rumApplicationId")).as_deref())?;
    let object = |name: &str| context.get(name).and_then(Value::as_object);
    // The context's own evidence, as Node reads it: a Web Vital's needs its two p75s, a funnel's
    // its name, its steps and its two rates.
    let web_vitals = object("webVitals").filter(|vitals| {
        vital_of(vitals.get("vitalKey").and_then(Value::as_str)).is_some()
            && number(vitals.get("recentP75")).is_some()
            && number(vitals.get("baselineP75")).is_some()
    });
    let funnel = object("funnel").filter(|funnel| {
        ["funnelName", "fromStepName", "toStepName"]
            .iter()
            .all(|name| text(funnel.get(*name)).is_some())
            && number(funnel.get("recentConversionRatePercent")).is_some()
            && number(funnel.get("baselineConversionRatePercent")).is_some()
    });
    let frustration = object("frustration");
    let has_evidence = frustration.is_some()
        || web_vitals.is_some()
        || funnel.is_some()
        || ["route", "failingSelector", "summary"]
            .iter()
            .any(|name| text(context.get(*name)).is_some())
        || ["browserErrors", "networkErrors"].iter().any(|name| {
            context
                .get(*name)
                .and_then(Value::as_array)
                .is_some_and(|errors| !errors.is_empty())
        });
    if !has_evidence {
        return None;
    }
    let mut target = RumUxTarget {
        rum_application_name: text(context.get("rumApplicationName")),
        insight_id: triggered_by_insight
            .or_else(|| uuid_of(text(context.get("insightId")).as_deref())),
        route: text(context.get("route")),
        ..RumUxTarget::default()
    };
    match kind {
        RumUxFixKind::Frustration => {
            target.dominant_signal = frustration.map(|frustration| {
                text(frustration.get("dominantSignal")).unwrap_or_else(|| "total".to_string())
            });
            target.element_or_signal = text(context.get("failingSelector"));
        }
        RumUxFixKind::WebVitals => {
            let vitals = web_vitals?;
            let vital = vital_of(vitals.get("vitalKey").and_then(Value::as_str))?;
            target.vital = Some(vital);
            target.vital_name = text(vitals.get("metricName")).or_else(|| {
                vital
                    .rule()
                    .aliases
                    .first()
                    .map(|alias| (*alias).to_string())
            });
        }
        RumUxFixKind::Funnel => {
            let funnel = funnel?;
            let field = |name: &str| text(funnel.get(name));
            target.saved_view_id = field("savedViewId");
            target.funnel_name = field("funnelName");
            target.funnel_source = Some(
                if funnel.get("funnelSource").and_then(Value::as_str) == Some("saved-funnel") {
                    "saved-funnel"
                } else {
                    "inferred-transition"
                }
                .to_string(),
            );
            target.step_index = number(funnel.get("stepIndex"));
            target.from_step_kind = field("fromStepKind");
            target.from_step_name = field("fromStepName");
            target.to_step_kind = field("toStepKind");
            target.to_step_name = field("toStepName");
            target.prior_healthy_conversion_rate_percent =
                number(funnel.get("baselineConversionRatePercent"));
        }
    }
    Some((kind, app_id, target))
}

fn unverifiable(summary: &str) -> FixProductionVerdict {
    FixProductionVerdict::new(FixProductionStatus::Unverifiable, summary)
}

impl FixProductionVerifier {
    /// A RUM UX fix's check (`RumUxFixWatch.verify`): its baseline once, then its deploy, then
    /// the deployed fix's users measured the same way.
    pub(super) async fn verify_rum_ux_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let thresholds = RUM_UX_FIX_THRESHOLDS;
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<RumUxFixBaseline> = fix.baseline("rumUx");
        if baseline.is_none() {
            let (kind, app_id, target) = match self.rum_ux_target(fix).await? {
                Ok(target) => target,
                Err(verdict) => {
                    self.settle(fix, run, verdict, None).await?;
                    return Ok(());
                }
            };
            let reading = RumUxReading {
                kind,
                route: target.route.as_deref(),
                vital: target.vital,
                vital_name: target.vital_name.as_deref(),
                saved_view_id: target.saved_view_id.as_deref(),
                step_index: target.step_index,
                from_step_kind: target.from_step_kind.as_deref(),
                from_step_name: target.from_step_name.as_deref(),
                to_step_kind: target.to_step_kind.as_deref(),
                to_step_name: target.to_step_name.as_deref(),
            };
            let from = merged_at - Duration::hours(thresholds.baseline_window_hours);
            let measured = self
                .measure_rum_ux(
                    fix.project_id,
                    app_id,
                    &reading,
                    from,
                    merged_at,
                    merged_at,
                    None,
                )
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The RUM UX baseline before the merge could not be read in the 14 days after the fix merged, so whether user experience improved cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let value_of = |of: RumUxFixKind| (kind == of).then_some(measure.value);
            let measured_baseline = RumUxFixBaseline {
                kind,
                rum_application_id: app_id.to_string(),
                rum_application_name: target.rum_application_name.clone(),
                insight_id: target.insight_id.map(|id| id.to_string()),
                route: target.route.clone(),
                dominant_signal: target.dominant_signal.clone(),
                element_or_signal: target.element_or_signal.clone(),
                vital_key: target.vital.map(|vital| vital.key().to_string()),
                vital_name: target.vital_name.clone(),
                saved_view_id: target.saved_view_id.clone(),
                funnel_name: target.funnel_name.clone(),
                funnel_source: target.funnel_source.clone(),
                step_index: target.step_index,
                from_step_kind: target.from_step_kind.clone(),
                from_step_name: target.from_step_name.clone(),
                to_step_kind: target.to_step_kind.clone(),
                to_step_name: target.to_step_name.clone(),
                baseline_frustration_rate: value_of(RumUxFixKind::Frustration),
                baseline_p75: value_of(RumUxFixKind::WebVitals),
                baseline_conversion_rate_percent: value_of(RumUxFixKind::Funnel),
                prior_healthy_conversion_rate_percent: target.prior_healthy_conversion_rate_percent,
                baseline_sample_count: measure.sample_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "rumUx", json!(measured_baseline))
                .await?;
            if let Some(thin) = decide_rum_ux_baseline(
                kind,
                &measure,
                measured_baseline.prior_healthy_conversion_rate_percent,
                &measured_baseline.subject(),
            ) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }
        let Some(baseline) = baseline else {
            return Ok(());
        };
        let Some(app_id) = uuid_of(Some(&baseline.rum_application_id)) else {
            self.settle(
                fix,
                run,
                unverifiable("The RUM UX baseline carries no valid RUM application ID, so post-deploy telemetry cannot be measured."),
                None,
            )
            .await?;
            return Ok(());
        };
        let Some(shipped) = self.await_deploy(fix, run, Some(app_id), merged_at).await? else {
            return Ok(());
        };
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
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
        let mut since_deploy = None;
        if has_run_a_day {
            let reading = baseline.reading();
            let measured: Result<RumUxMeasure, String> = async {
                let version = self
                    .rum_version_to_read(
                        fix.project_id,
                        app_id,
                        baseline.kind,
                        shipped.deployed_version.as_deref(),
                        shipped.deployed_at,
                        run.now,
                    )
                    .await;
                let from = since_deploy_window_start(&shipped, version.as_deref());
                self.measure_rum_ux(
                    fix.project_id,
                    app_id,
                    &reading,
                    from,
                    run.now,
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
                    "The RUM UX telemetry since the deploy could not be read before the watch ended, so whether user experience improved cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        let target = decide_rum_ux_verdict(&RumUxVerdictInput {
            kind: baseline.kind,
            deployed_at: shipped.deployed_at,
            now: run.now,
            baseline: RumUxMeasure {
                value: baseline.baseline_value(),
                sample_count: baseline.baseline_sample_count,
                ..RumUxMeasure::default()
            },
            target_value: baseline.prior_healthy_conversion_rate_percent,
            since_deploy,
            deploy_label: &shipped.label(),
            subject_label: &baseline.subject(),
            vital: baseline.vital(),
        });
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: Some(app_id),
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await
            .verdict;
        let status = verdict.status;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;
        if matches!(
            status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            if let Some(insight_id) = uuid_of(baseline.insight_id.as_deref()) {
                self.mark_insight(fix, insight_id, status).await;
            }
        }
        Ok(())
    }

    /// What a RUM UX fix measures (`readTarget`): its insight's evidence, else its task's
    /// `rumUxFix` context.
    async fn rum_ux_target(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<(RumUxFixKind, Uuid, RumUxTarget), FixProductionVerdict>, AiError> {
        let Some(run) = self.read_run(fix).await? else {
            return Ok(Err(unverifiable(
                "The task that opened this UX fix no longer exists, so it cannot be verified in production.",
            )));
        };
        if let Some(insight_id) = run.insight_id {
            if let Some(insight) = self.read_insight(fix, insight_id).await? {
                if let (Some(id), Some(insight_type)) =
                    (insight.id, insight.insight_type.as_deref())
                {
                    if let Some(target) =
                        target_from_insight(insight_type, id, insight.evidence.as_ref())
                    {
                        return Ok(Ok(target));
                    }
                }
            }
        }
        let context = run
            .task_context
            .as_ref()
            .and_then(|context| context.get("rumUxFix"));
        Ok(target_from_task_context(context, run.insight_id).ok_or_else(|| {
            unverifiable(
                "The RUM UX fix carries no verifiable RUM application, route, Web Vital, or funnel target, so it cannot be verified in production.",
            )
        }))
    }

    /// The deployed version to read the fix's users by - only when the app's telemetry reports
    /// it, so a deploy named `2.3.2` beside an SDK reporting `v2.3.2`, or nothing, never reads no
    /// session at all (`rumVersionToRead`). Never for a funnel.
    async fn rum_version_to_read(
        &self,
        project_id: Uuid,
        app_id: Uuid,
        kind: RumUxFixKind,
        deployed_version: Option<&str>,
        deployed_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Option<String> {
        let version = deployed_version.filter(|version| !version.is_empty())?;
        if kind == RumUxFixKind::Funnel {
            return None;
        }
        let mut statement = Statement::new();
        if kind == RumUxFixKind::Frustration {
            statement
                .push_sql("SELECT count() AS cnt FROM RumSessionV1 WHERE projectId = ")
                .push_param(ChParamType::String, project_id.to_string())
                .push_sql(" AND rumApplicationId = ")
                .push_param(ChParamType::String, app_id.to_string())
                .push_sql(" AND startTime >= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(deployed_at))
                .push_sql(" AND startTime <= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(now))
                .push_sql(" AND retentionDate >= today() AND ")
                .push_sql(PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL)
                .push_sql(" = ")
                .push_param(ChParamType::String, version.to_string())
                .push_sql(" LIMIT 1");
        } else {
            statement
                .push_sql("SELECT count() AS cnt FROM MetricItemV3 WHERE projectId = ")
                .push_param(ChParamType::String, project_id.to_string())
                .push_sql(" AND assumeNotNull(primaryEntityType) = ")
                .push_param(
                    ChParamType::String,
                    ou_telemetry::service_resolution::RUM_APPLICATION_ENTITY_TYPE.to_string(),
                )
                .push_sql(" AND primaryEntityId = ")
                .push_param(ChParamType::String, app_id.to_string())
                .push_sql(" AND time >= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(deployed_at))
                .push_sql(" AND time <= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(now))
                .push_sql(" AND (attributes['app.version'] = ")
                .push_param(ChParamType::String, version.to_string())
                .push_sql(" OR attributes['service.version'] = ")
                .push_param(ChParamType::String, version.to_string())
                .push_sql(") LIMIT 1");
        }
        match self
            .clickhouse
            .query_statement_json_values(&statement, &read_settings())
            .await
        {
            Ok(rows) => (rows
                .first()
                .map_or(0, |row| read_non_negative_int(row, "cnt"))
                > 0)
            .then(|| version.to_string()),
            Err(error) => {
                tracing::debug!(
                    "RumUxFixWatch: could not check deployed version reporting for RUM application {app_id}; reading by deploy time instead: {error}"
                );
                None
            }
        }
    }

    /// A window of the fix's users, measured as its kind is (`measureWindow`); a saved funnel's
    /// people may finish it up to `now`.
    #[allow(clippy::too_many_arguments)]
    async fn measure_rum_ux(
        &self,
        project_id: Uuid,
        app_id: Uuid,
        reading: &RumUxReading<'_>,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        now: DateTime<Utc>,
        version: Option<String>,
    ) -> Result<RumUxMeasure, String> {
        let nothing = RumUxMeasure::default();
        if to <= from {
            return Ok(nothing);
        }
        match reading.kind {
            RumUxFixKind::Frustration => {
                let route = reading
                    .route
                    .filter(|route| !route.is_empty())
                    .map(normalize_rum_route_for_fingerprint);
                let statement = frustration_measure_statement(
                    project_id,
                    app_id,
                    route.is_some(),
                    from,
                    to,
                    version.as_deref(),
                );
                let rows = self
                    .clickhouse
                    .query_statement_json_values(&statement, &read_settings())
                    .await
                    .map_err(|error| error.to_string())?;
                let (mut sessions, mut events) = (0u64, 0u64);
                for row in &rows {
                    if let Some(route) = &route {
                        let row_route = read_trimmed_string(row, "route");
                        if row_route.is_empty()
                            || normalize_rum_route_for_fingerprint(&row_route) != *route
                        {
                            continue;
                        }
                    }
                    sessions += read_non_negative_int(row, "sessionCount");
                    events += read_non_negative_int(row, "frustrationEventCount");
                }
                Ok(RumUxMeasure {
                    value: if sessions > 0 {
                        events as f64 / sessions as f64
                    } else {
                        0.0
                    },
                    sample_count: sessions as f64,
                    event_count: Some(events as f64),
                    converted_count: None,
                })
            }
            RumUxFixKind::WebVitals => {
                let statement = web_vitals_measure_statement(
                    project_id,
                    app_id,
                    reading.vital.unwrap_or(CoreWebVital::Lcp),
                    reading.vital_name,
                    reading.route,
                    from,
                    to,
                    version.as_deref(),
                );
                let rows = self
                    .clickhouse
                    .query_statement_json_values(&statement, &read_settings())
                    .await
                    .map_err(|error| error.to_string())?;
                let row = rows.first().cloned().unwrap_or(Value::Null);
                let sample_count = read_non_negative_int(&row, "sampleCount");
                let p75 = read_optional_finite_number(&row, "p75").unwrap_or(0.0);
                Ok(RumUxMeasure {
                    value: if sample_count > 0 { p75.max(0.0) } else { 0.0 },
                    sample_count: sample_count as f64,
                    ..RumUxMeasure::default()
                })
            }
            RumUxFixKind::Funnel => {
                if let Some(measure) = self
                    .measure_saved_funnel(project_id, app_id, reading, from, to, now)
                    .await?
                {
                    return Ok(measure);
                }
                let (Some(from_kind), Some(from_name), Some(to_kind), Some(to_name)) = (
                    reading.from_step_kind.filter(|text| !text.is_empty()),
                    reading.from_step_name.filter(|text| !text.is_empty()),
                    reading.to_step_kind.filter(|text| !text.is_empty()),
                    reading.to_step_name.filter(|text| !text.is_empty()),
                ) else {
                    return Ok(nothing);
                };
                let statement = inferred_funnel_measure_statement(
                    project_id,
                    app_id,
                    &format!("{from_kind}:{from_name}"),
                    &format!("{to_kind}:{to_name}"),
                    from,
                    to,
                );
                let rows = self
                    .clickhouse
                    .query_statement_json_values(&statement, &read_settings())
                    .await
                    .map_err(|error| error.to_string())?;
                let row = rows.first().cloned().unwrap_or(Value::Null);
                let entered = read_non_negative_int(&row, "enteredCount");
                let converted = entered.min(read_non_negative_int(&row, "convertedCount"));
                Ok(RumUxMeasure {
                    value: if entered > 0 {
                        converted as f64 / entered as f64 * 100.0
                    } else {
                        0.0
                    },
                    sample_count: entered as f64,
                    event_count: None,
                    converted_count: Some(converted as f64),
                })
            }
        }
    }
}

impl FixProductionVerifier {
    /// A saved funnel's step, read as its Funnels page reads it (`measureFunnel`'s saved view):
    /// the people who entered the step and those who went on to the next, each given the
    /// funnel's window (at most an hour) to finish it inside `from`..`to`. None when the funnel
    /// is not saved, is gone, or its definition or step cannot be read: its transition is
    /// measured instead.
    async fn measure_saved_funnel(
        &self,
        project_id: Uuid,
        app_id: Uuid,
        reading: &RumUxReading<'_>,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<RumUxMeasure>, String> {
        let Some(saved_view_id) = uuid_of(reading.saved_view_id) else {
            return Ok(None);
        };
        let definition: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "definition" FROM "RumProductAnalyticsSavedView"
               WHERE "_id" = $1 AND "projectId" = $2 AND "rumApplicationId" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(saved_view_id)
        .bind(project_id)
        .bind(app_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let Some(definition) = definition
            .flatten()
            .as_ref()
            .and_then(FunnelDefinition::read)
        else {
            return Ok(None);
        };
        let window_ms = definition
            .window_ms
            .min(PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS);
        // Right-censored, so the people who entered have the window to finish.
        let censored = to - Duration::milliseconds(window_ms);
        let end = if censored > from { censored } else { to };
        let steps = read_funnel(
            &self.clickhouse,
            &FunnelRead {
                project_id,
                rum_application_id: app_id,
                start: from,
                end,
                steps: &definition.steps,
                filters: &definition.filters,
                window_ms,
                now,
            },
        )
        .await?;
        let step_index = reading
            .step_index
            .filter(|index| *index >= 1.0)
            .map_or(1, |index| index as usize);
        let (Some(entered_step), Some(converted_step)) =
            (steps.get(step_index - 1), steps.get(step_index))
        else {
            return Ok(None);
        };
        let entered = entered_step.people;
        let converted = entered.min(converted_step.people);
        Ok(Some(RumUxMeasure {
            value: if entered > 0 {
                converted as f64 / entered as f64 * 100.0
            } else {
                0.0
            },
            sample_count: entered as f64,
            event_count: None,
            converted_count: Some(converted as f64),
        }))
    }
}

/// The sessions of an app and their frustration events, by route or app-wide
/// (`buildFrustrationMeasureStatement`): each session folded to its last write, filed under every
/// page it went through.
pub(super) fn frustration_measure_statement(
    project_id: Uuid,
    app_id: Uuid,
    has_route_filter: bool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    version: Option<&str>,
) -> Statement {
    let mut statement = Statement::new();
    let session_total = "toInt64(argMax(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount, version)) AS sessionFrustrationTotal";
    if has_route_filter {
        statement.push_sql(&format!(
            "SELECT route, toFloat64(count()) AS sessionCount, toFloat64(sum(sessionFrustrationTotal)) AS frustrationEventCount \
             FROM (SELECT sessionId, {session_total}, argMax({PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL}, version) AS sessionAppVersion, \
             argMax(entryUrl, version) AS aggEntryUrl, argMax(routes, version) AS aggRoutes, \
             arrayDistinct(arrayFilter(normalizedRoute -> normalizedRoute != '', if(notEmpty(aggRoutes), arrayMap(rawRoute -> {}, aggRoutes), if(aggEntryUrl != '', [{}], ['/'])))) AS normalizedRoutes \
             FROM RumSessionV1 WHERE projectId = ",
            product_analytics_page_of_url_sql("rawRoute"),
            product_analytics_page_of_url_sql("aggEntryUrl"),
        ));
    } else {
        statement.push_sql(&format!(
            "SELECT '' AS route, toFloat64(count()) AS sessionCount, toFloat64(sum(sessionFrustrationTotal)) AS frustrationEventCount \
             FROM (SELECT sessionId, {session_total}, argMax({PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL}, version) AS sessionAppVersion \
             FROM RumSessionV1 WHERE projectId = "
        ));
    }
    statement
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND rumApplicationId = ")
        .push_param(ChParamType::String, app_id.to_string())
        .push_sql(" AND startTime >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(" AND startTime <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(to))
        .push_sql(" AND retentionDate >= today() GROUP BY sessionId)");
    if has_route_filter {
        statement.push_sql(
            " ARRAY JOIN if(notEmpty(normalizedRoutes), normalizedRoutes, ['/']) AS route",
        );
    }
    if let Some(version) = version {
        statement
            .push_sql(" WHERE sessionAppVersion = ")
            .push_param(ChParamType::String, version.to_string());
    }
    if has_route_filter {
        statement
            .push_sql(" GROUP BY route ORDER BY sessionCount DESC LIMIT ")
            .push_param(ChParamType::UInt64, MAX_FRUSTRATION_ROUTES_READ.to_string());
    }
    statement
}

/// The p75 of an app's Web Vital, on a route or app-wide, in a version or any
/// (`buildWebVitalsMeasureStatement`): under every name the vital is reported by, and the one
/// the insight named.
#[allow(clippy::too_many_arguments)]
pub(super) fn web_vitals_measure_statement(
    project_id: Uuid,
    app_id: Uuid,
    vital: CoreWebVital,
    vital_name: Option<&str>,
    route: Option<&str>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    version: Option<&str>,
) -> Statement {
    let mut names: Vec<String> = vital
        .rule()
        .aliases
        .iter()
        .map(|alias| (*alias).to_string())
        .collect();
    if let Some(name) = vital_name.filter(|name| !name.is_empty()) {
        if !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    let mut statement = Statement::new();
    statement
        .push_sql(
            "SELECT toFloat64(quantile(0.75)(if(isNotNull(value), value, if(isNotNull(count) AND count > 0, sum / count, NULL)))) AS p75, \
             toFloat64(countIf(isNotNull(value) OR (isNotNull(count) AND count > 0))) AS sampleCount \
             FROM MetricItemV3 WHERE projectId = ",
        )
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND assumeNotNull(primaryEntityType) = ")
        .push_param(
            ChParamType::String,
            ou_telemetry::service_resolution::RUM_APPLICATION_ENTITY_TYPE.to_string(),
        )
        .push_sql(" AND primaryEntityId = ")
        .push_param(ChParamType::String, app_id.to_string())
        .push_sql(" AND name IN ")
        .push_text_array_param(&names, ou_db_ch::ParamOptions::plain())
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(to))
        .push_sql(" AND (isNotNull(value) OR (isNotNull(count) AND count > 0))");
    if let Some(route) = route.filter(|route| !route.is_empty()) {
        statement
            .push_sql(" AND multiIf(attributes[")
            .push_param(ChParamType::String, PRIMARY_ROUTE_ATTRIBUTE.to_string())
            .push_sql("] != '', attributes[")
            .push_param(ChParamType::String, PRIMARY_ROUTE_ATTRIBUTE.to_string())
            .push_sql("], attributes[")
            .push_param(ChParamType::String, FALLBACK_ROUTE_ATTRIBUTE.to_string())
            .push_sql("] != '', attributes[")
            .push_param(ChParamType::String, FALLBACK_ROUTE_ATTRIBUTE.to_string())
            .push_sql("], '') = ")
            .push_param(ChParamType::String, route.to_string());
    }
    if let Some(version) = version {
        statement
            .push_sql(" AND (attributes['app.version'] = ")
            .push_param(ChParamType::String, version.to_string())
            .push_sql(" OR attributes['service.version'] = ")
            .push_param(ChParamType::String, version.to_string())
            .push_sql(")");
    }
    statement
}

/// The sessions that entered a step and those that went straight on to the next, in an inferred
/// funnel transition (`buildInferredFunnelMeasureStatement`): each session's page and custom
/// events, in order, distinct, the first 50.
pub(super) fn inferred_funnel_measure_statement(
    project_id: Uuid,
    app_id: Uuid,
    from_step_key: &str,
    to_step_key: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT toFloat64(countIf(has(orderedSteps, ")
        .push_param(ChParamType::String, from_step_key.to_string())
        .push_sql("))) AS enteredCount, toFloat64(countIf(has(arrayMap(idx -> (orderedSteps[idx], orderedSteps[idx + 1]), range(1, length(orderedSteps))), (")
        .push_param(ChParamType::String, from_step_key.to_string())
        .push_sql(", ")
        .push_param(ChParamType::String, to_step_key.to_string())
        .push_sql(")))) AS convertedCount FROM (SELECT sessionId, arraySlice(arrayDistinct(arrayMap(ev -> ev.2, arraySort(ev -> ev.1, groupArray((toUnixTimestamp64Milli(time), concat(toString(kind), ':', name)))))), 1, ")
        .push_param(
            ChParamType::UInt64,
            PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION.to_string(),
        )
        .push_sql(") AS orderedSteps FROM RumProductAnalyticsEventV1 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND rumApplicationId = ")
        .push_param(ChParamType::String, app_id.to_string())
        .push_sql(" AND kind IN ")
        .push_text_array_param(
            &[EVENT_KIND_PAGE.to_string(), EVENT_KIND_CUSTOM.to_string()],
            ou_db_ch::ParamOptions::plain(),
        )
        .push_sql(" AND name != '' AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(to))
        .push_sql(" GROUP BY sessionId)");
    statement
}
