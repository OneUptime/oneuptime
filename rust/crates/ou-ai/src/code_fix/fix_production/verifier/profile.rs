//! The Profile check (Node's `ProfileFixWatch`, #13177): a merged profile optimization fix
//! (`ProfileHotspot`), watched in production.
//!
//! What it measures is decided once, on the fix's first check, from the `ProfileHotspot` insight
//! that opened it - or the service and function an outside pull request names - and kept with
//! the function's own-code share in the week before the merge (`productionBaseline.profile`).
//! Then the deploy that ships it is found like any fix's, the function's own-code share after the
//! deploy's rollout grace is measured once the fix has run a day and about hourly after, and
//! [`decide_profile_verdict`] decides. A verified fix resolves the insight; a regressed one
//! reopens it.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::InteractionProps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    since_deploy_window_start, to_iso, uuid_of, FixProductionVerifier, FollowedFix, VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::profile_verdict::{
    decide_profile_baseline, decide_profile_verdict, describe_profile_category,
    describe_profile_function, ProfileMeasure, ProfileVerdictInput, PROFILE_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::side_effect_guard::SideEffectGuardInput;
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::code_fix::profile_evidence::{focus_share, resolve_kind};
use crate::AiError;

/// What a profile fix measured before its merge (`ProfileFixBaseline`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileFixBaseline {
    pub service_id: String,
    pub function_name: String,
    #[serde(default)]
    pub file_name: String,
    pub profile_type: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    pub own_share: f64,
    pub window_sample_count: f64,
    pub function_sample_count: f64,
    pub from: String,
    pub to: String,
}

impl ProfileFixBaseline {
    fn measure(&self) -> ProfileMeasure {
        ProfileMeasure {
            own_share: self.own_share,
            window_sample_count: self.window_sample_count,
            function_sample_count: self.function_sample_count,
        }
    }
}

/// What a profile fix measures, before its baseline is read (`ProfileTarget`).
#[derive(Debug, Clone)]
struct ProfileTarget {
    service_id: Uuid,
    function_name: String,
    file_name: String,
    profile_type: String,
    category: String,
    insight_id: Option<Uuid>,
}

/// The profile insight's evidence, as far as the check reads it (`ProfileInsightEvidence`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileInsightEvidence {
    #[serde(default)]
    function_name: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    profile_type: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    service_id: Option<String>,
}

/// A text, none when empty.
fn non_empty(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.is_empty()).map(str::to_string)
}

impl FixProductionVerifier {
    /// A profile fix's check (`ProfileFixWatch.verify`): its baseline once, then its deploy,
    /// then the function's own-code share in the deployed fix.
    pub(super) async fn verify_profile_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let thresholds = PROFILE_FIX_THRESHOLDS;
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<ProfileFixBaseline> = fix.baseline("profile");
        if baseline.is_none() {
            let target = match self.profile_target(fix).await? {
                Ok(target) => target,
                Err(verdict) => {
                    self.settle(fix, run, verdict, None).await?;
                    return Ok(());
                }
            };
            let from = merged_at - Duration::days(thresholds.baseline_days);
            let measured = self
                .measure_function(
                    fix.project_id,
                    target.service_id,
                    &target.function_name,
                    &target.file_name,
                    &target.profile_type,
                    from,
                    merged_at,
                )
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The service's profiles in the week before the merge could not be read in the 14 days after the fix merged, so whether it made the code faster cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = ProfileFixBaseline {
                service_id: target.service_id.to_string(),
                function_name: target.function_name,
                file_name: target.file_name,
                profile_type: target.profile_type,
                category: target.category,
                insight_id: target.insight_id.map(|id| id.to_string()),
                own_share: measure.own_share,
                window_sample_count: measure.window_sample_count,
                function_sample_count: measure.function_sample_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "profile", json!(measured_baseline))
                .await?;
            if let Some(thin) = decide_profile_baseline(
                measure,
                &describe_profile_function(&measured_baseline.function_name),
                &describe_profile_category(Some(&measured_baseline.category)),
            ) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }
        let Some(baseline) = baseline else {
            return Ok(());
        };
        let Some(service_id) = uuid_of(Some(&baseline.service_id)) else {
            return Ok(());
        };
        let Some(shipped) = self
            .await_deploy(fix, run, Some(service_id), merged_at)
            .await?
        else {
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
        let mut since_deploy = None;
        if has_run_a_day {
            let measured = self
                .measure_function(
                    fix.project_id,
                    service_id,
                    &baseline.function_name,
                    &baseline.file_name,
                    &baseline.profile_type,
                    since_deploy_window_start(&shipped, None),
                    run.now,
                )
                .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The service's profiles since the deploy could not be read before the watch ended, so whether the fix reduced the function's share cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        let target = decide_profile_verdict(&ProfileVerdictInput {
            deployed_at: shipped.deployed_at,
            now: run.now,
            baseline: baseline.measure(),
            since_deploy,
            deploy_label: &shipped.label(),
            function_label: &describe_profile_function(&baseline.function_name),
            category_noun: &describe_profile_category(Some(&baseline.category)),
        });
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: Some(service_id),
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

    /// One function's own-code share of a service's profile window (`measureFunction`): read
    /// through the function's focus, so a function optimized away entirely (no samples) still
    /// reports the service's samples and a share of 0. As OneUptime itself.
    #[allow(clippy::too_many_arguments)]
    async fn measure_function(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        function_name: &str,
        file_name: &str,
        profile_type: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<ProfileMeasure, String> {
        let nothing = ProfileMeasure {
            own_share: 0.0,
            window_sample_count: 0.0,
            function_sample_count: 0.0,
        };
        if to <= from {
            return Ok(nothing);
        }
        let Some(profiles) = &self.profiles else {
            return Err("this server reads no profiles for the checks".to_string());
        };
        let root = InteractionProps::root();
        let mut scope = serde_json::Map::new();
        scope.insert("serviceIds".to_string(), json!([service_id.to_string()]));
        scope.insert("startTime".to_string(), json!(to_iso(from)));
        scope.insert("endTime".to_string(), json!(to_iso(to)));
        let types = profiles
            .profile_types(&root, project_id, &Value::Object(scope.clone()))
            .await
            .map_err(|error| error.to_string())?;
        let activity: Vec<serde_json::Map<String, Value>> = types
            .get("profileTypes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .cloned()
            .collect();
        let Some(kind) = resolve_kind(&activity, Some(profile_type)) else {
            return Ok(nothing);
        };
        scope.insert("functionName".to_string(), json!(function_name));
        scope.insert("fileName".to_string(), json!(file_name));
        scope.insert("profileTypes".to_string(), json!(kind.types));
        let focus = profiles
            .function_focus(&root, project_id, &Value::Object(scope))
            .await
            .map_err(|error| error.to_string())?;
        let (own_share, window_sample_count, function_sample_count) = focus_share(&focus);
        Ok(ProfileMeasure {
            own_share,
            window_sample_count,
            function_sample_count,
        })
    }

    /// What the profile fix targets, or the verdict that it cannot be measured (`readTarget`).
    async fn profile_target(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<ProfileTarget, FixProductionVerdict>, AiError> {
        let run = self.read_run(fix).await?;
        let external: Option<super::ExternalWatch> = fix.baseline("externalWatch");
        if let (None, Some(watch)) = (&run, &external) {
            let service_id = uuid_of(watch.target_service_id.as_deref());
            let function_name = non_empty(watch.target_function_name.as_deref());
            if let (Some(service_id), Some(function_name)) = (service_id, function_name) {
                let profile_type = non_empty(watch.target_profile_type.as_deref())
                    .unwrap_or_else(|| "cpu".to_string());
                return Ok(Ok(ProfileTarget {
                    service_id,
                    function_name,
                    file_name: watch.target_file_name.clone().unwrap_or_default(),
                    category: profile_type.clone(),
                    profile_type,
                    insight_id: uuid_of(watch.target_insight_id.as_deref()),
                }));
            }
            if uuid_of(watch.target_insight_id.as_deref()).is_none() {
                return Ok(Err(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "This watched pull request names no service and function to measure in profiles.",
                )));
            }
        }
        if run.is_none() && external.is_none() {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The task that opened this fix no longer exists, so the profiled function it optimized cannot be measured.",
            )));
        }
        let insight_id = run.as_ref().and_then(|run| run.insight_id).or_else(|| {
            external
                .as_ref()
                .and_then(|watch| uuid_of(watch.target_insight_id.as_deref()))
        });
        let Some(insight_id) = insight_id else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The task that opened this fix names no profile insight, so the function it optimized cannot be measured.",
            )));
        };
        let insight = self.read_insight(fix, insight_id).await?;
        let evidence: Option<ProfileInsightEvidence> = insight
            .as_ref()
            .and_then(|insight| insight.evidence.as_ref())
            .and_then(|evidence| evidence.get("profile"))
            .filter(|profile| profile.is_object())
            .and_then(|profile| serde_json::from_value(profile.clone()).ok());
        let found = insight.as_ref().filter(|insight| {
            insight.id.is_some() && insight.insight_type.as_deref() == Some("ProfileHotspot")
        });
        let (Some(insight), Some(evidence)) = (found, evidence) else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The profile insight this fix was opened for no longer exists or names no function, so it cannot be verified.",
            )));
        };
        let Some(function_name) = non_empty(evidence.function_name.as_deref()) else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The profile insight this fix was opened for no longer exists or names no function, so it cannot be verified.",
            )));
        };
        let Some(service_id) = insight
            .telemetry_service_id
            .or_else(|| uuid_of(evidence.service_id.as_deref()))
        else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The profile insight this fix was opened for names no service, so its profiles cannot be measured.",
            )));
        };
        let profile_type =
            non_empty(evidence.profile_type.as_deref()).unwrap_or_else(|| "cpu".to_string());
        Ok(Ok(ProfileTarget {
            service_id,
            function_name,
            file_name: evidence.file_name.clone().unwrap_or_default(),
            category: non_empty(evidence.category.as_deref())
                .unwrap_or_else(|| profile_type.clone()),
            profile_type,
            insight_id: insight.id,
        }))
    }
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod coverage_tests;
