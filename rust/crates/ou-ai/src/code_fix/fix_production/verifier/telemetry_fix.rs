//! The Telemetry check (Node's `TelemetryFixWatch`): a merged telemetry improvement - spans for
//! `ImproveTracing`, logs for `ImproveLogging`, both for `ImproveInstrumentation` - watched in
//! production.
//!
//! On the fix's first check its pull request's diff is read from GitHub, and the text quoted on
//! the lines it adds ([`read_added_quoted_text`]) is looked for in the week before the merge - in
//! the service the improvement was asked for, or the whole project for an instrumentation fix of
//! an incident, which names no service. What was not there is what the fix adds, and it is kept
//! with how many spans and logs the service sent (`productionBaseline.telemetry`).
//!
//! Then the deploy that ships it is found like any fix's, and once the fix has run a day - about
//! hourly after - the deployed fix's telemetry is searched for what it adds, and the service's
//! spans and logs are counted, for [`decide_telemetry_verdict`] to decide. An instrumentation fix
//! of an incident or an alert says how it went on that incident's (or alert's) feed.

use chrono::{DateTime, Duration, Utc};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    since_deploy_window_start, to_iso, uuid_of, FixProductionVerifier, FollowedFix, ShippedFix,
    VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::feed::{
    post_note, pull_request_link, REGRESSED_NOTE_COLOR, VERIFIED_NOTE_COLOR,
};
use crate::code_fix::fix_production::recurrence_verdict::RecurrenceSubjectKind;
use crate::code_fix::fix_production::side_effect_guard::{
    GuardedFixProductionVerdict, SideEffectGuardInput,
};
use crate::code_fix::fix_production::telemetry::FixTelemetryWindow;
use crate::code_fix::fix_production::telemetry_verdict::{
    decide_telemetry_baseline, decide_telemetry_verdict, read_added_quoted_text, TelemetryArrival,
    TelemetryArrivalKind, TelemetryFixSignal, TelemetrySignalCounts, TelemetryVerdictInput,
    TELEMETRY_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::AiError;

/// What a telemetry improvement adds that was not there before (`TelemetryFixBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryFixBaseline {
    /// The service whose telemetry is read; none for the whole project's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    pub signals: Vec<TelemetryFixSignal>,
    /// The text the fix adds that no span or log carried in the window.
    pub candidates: Vec<String>,
    pub span_count: u64,
    pub log_count: u64,
    /// The insight that asked for it (a `TraceMissingTracing`), resolved or reopened with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    pub from: String,
    pub to: String,
}

/// What a telemetry improvement is watched in (`TelemetryTarget`).
#[derive(Debug, Clone)]
struct TelemetryTarget {
    service_id: Option<Uuid>,
    signals: Vec<TelemetryFixSignal>,
    insight_id: Option<Uuid>,
}

/// The kinds of arrival `signals` look for (`kindsOf`).
fn kinds_of(signals: &[TelemetryFixSignal]) -> Vec<TelemetryArrivalKind> {
    signals
        .iter()
        .flat_map(|signal| signal.arrival_kinds())
        .collect()
}

/// A signal a pull request registered from outside names.
fn signal_of(value: &Value) -> Option<TelemetryFixSignal> {
    match value.as_str() {
        Some("Spans") => Some(TelemetryFixSignal::Spans),
        Some("Logs") => Some(TelemetryFixSignal::Logs),
        _ => None,
    }
}

impl FixProductionVerifier {
    /// A telemetry improvement's check (`TelemetryFixWatch.verify`): what it adds, once, then its
    /// deploy, then whether what it adds arrives without stopping the rest.
    pub(super) async fn verify_telemetry_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let thresholds = TELEMETRY_FIX_THRESHOLDS;
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<TelemetryFixBaseline> = fix.baseline("telemetry");
        if baseline.is_none() {
            // The run says where the improvement shows; it is read once, here.
            let fix_run = self.read_run(fix).await?;
            let external: Option<super::ExternalWatch> = fix.baseline("externalWatch");
            if fix_run.is_none() && external.is_none() {
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The task that opened this fix no longer exists, so what it adds cannot be looked for in production.",
                    ),
                    None,
                )
                .await?;
                return Ok(());
            }
            let outside_candidates = external
                .as_ref()
                .and_then(|watch| watch.target_telemetry_candidates.clone())
                .filter(|candidates| fix_run.is_none() && !candidates.is_empty());
            let texts = match outside_candidates {
                Some(candidates) => Some(candidates),
                None => self.read_added_texts(fix, run).await,
            };
            let Some(texts) = texts else {
                // GitHub could not be read: asked again next time, while a deploy is waited for.
                if decide_deploy_wait(merged_at, run.now).is_some() {
                    self.settle(
                        fix,
                        run,
                        FixProductionVerdict::new(
                            FixProductionStatus::Unverifiable,
                            "The fix's changes could not be read from GitHub in the 14 days after it merged, so what it adds cannot be looked for in production.",
                        ),
                        None,
                    )
                    .await?;
                }
                return Ok(());
            };
            let target = match &fix_run {
                Some(fix_run) => self.telemetry_target(fix, fix_run).await?,
                None => {
                    let watch = external.clone().unwrap_or_default();
                    let signals: Vec<TelemetryFixSignal> = watch
                        .target_telemetry_signals
                        .iter()
                        .flatten()
                        .filter_map(signal_of)
                        .collect();
                    TelemetryTarget {
                        service_id: uuid_of(watch.target_service_id.as_deref()),
                        signals: if signals.is_empty() {
                            vec![TelemetryFixSignal::Spans, TelemetryFixSignal::Logs]
                        } else {
                            signals
                        },
                        insight_id: uuid_of(watch.target_insight_id.as_deref()),
                    }
                }
            };
            let read = self
                .read_telemetry_baseline(fix.project_id, &target, &texts, merged_at)
                .await;
            // A deploy is waited for as long: the baseline as well.
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(read) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The telemetry of the week before the merge could not be read in the 14 days after the fix merged, so what the fix adds cannot be told apart.",
                    read,
                )
                .await?
            else {
                return Ok(());
            };
            self.save_baseline(fix, "telemetry", json!(read)).await?;
            if let Some(nothing) =
                decide_telemetry_baseline(read.candidates.len(), read.service_id.is_some())
            {
                self.settle(fix, run, nothing, None).await?;
                return Ok(());
            }
            baseline = Some(read);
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
        // Past the first day, read about hourly: in between there is nothing new.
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
        let mut arrivals: Vec<TelemetryArrival> = Vec::new();
        let mut since_counts: Option<TelemetrySignalCounts> = None;
        if has_run_a_day {
            let measured = self
                .read_telemetry_since_deploy(
                    fix.project_id,
                    &baseline,
                    service_id,
                    &shipped,
                    run.now,
                )
                .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some((found, counted)) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The deployed fix's telemetry could not be read before the watch ended, so whether what it adds arrives cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            arrivals = found;
            since_counts = counted;
        }
        let target = decide_telemetry_verdict(&TelemetryVerdictInput {
            deployed_at: shipped.deployed_at,
            now: run.now,
            signals: &baseline.signals,
            candidate_count: baseline.candidates.len(),
            arrivals: &arrivals,
            baseline_counts: service_id.map(|_| TelemetrySignalCounts {
                spans: baseline.span_count,
                logs: baseline.log_count,
            }),
            since_counts,
            deploy_label: &shipped.label(),
        });
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id,
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await;
        let status = verdict.verdict.status;
        self.settle(
            fix,
            run,
            verdict.verdict.clone(),
            shipped.is_new.then_some(&shipped),
        )
        .await?;
        if matches!(
            status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            self.post_telemetry_verdict(fix, &verdict).await?;
            if let Some(insight_id) = uuid_of(baseline.insight_id.as_deref()) {
                self.mark_insight(fix, insight_id, status).await;
            }
        }
        Ok(())
    }

    /// Where the improvement shows (`resolveTarget`): a request in Code opened for a
    /// `TraceMissingTracing` insight shows in its service's spans; otherwise as its recipe says.
    async fn telemetry_target(
        &self,
        fix: &FollowedFix,
        fix_run: &super::FixRun,
    ) -> Result<TelemetryTarget, AiError> {
        if fix_run.task_type.as_deref() == Some("CodeRequest") {
            if let Some(insight_id) = fix_run.insight_id {
                if let Some(insight) = self.read_insight(fix, insight_id).await? {
                    if insight.id.is_some()
                        && insight.insight_type.as_deref() == Some("TraceMissingTracing")
                    {
                        let from_evidence = insight
                            .evidence
                            .as_ref()
                            .and_then(|evidence| evidence.get("trace"))
                            .and_then(|trace| trace.get("serviceId"))
                            .and_then(Value::as_str)
                            .and_then(|id| uuid_of(Some(id)));
                        return Ok(TelemetryTarget {
                            service_id: insight.telemetry_service_id.or(from_evidence),
                            signals: vec![TelemetryFixSignal::Spans],
                            insight_id: insight.id,
                        });
                    }
                }
            }
        }
        // A logging or tracing improvement shows in the service it was asked for; an
        // instrumentation fix, which names no service, in the whole project (`targetOf`).
        let service_id = fix_run
            .task_context
            .as_ref()
            .and_then(|context| context.get("telemetryServiceId"))
            .and_then(Value::as_str)
            .and_then(|id| uuid_of(Some(id)));
        Ok(match fix_run.task_type.as_deref() {
            Some("ImproveTracing") => TelemetryTarget {
                service_id,
                signals: vec![TelemetryFixSignal::Spans],
                insight_id: None,
            },
            Some("ImproveLogging") => TelemetryTarget {
                service_id,
                signals: vec![TelemetryFixSignal::Logs],
                insight_id: None,
            },
            _ => TelemetryTarget {
                service_id: None,
                signals: vec![TelemetryFixSignal::Spans, TelemetryFixSignal::Logs],
                insight_id: None,
            },
        })
    }

    /// The text quoted on the lines the fix's pull request adds (`readAddedTexts`), or none when
    /// GitHub could not be asked (no token, a rate limit, GitHub down) - asked again next time. A
    /// pull request GitHub no longer knows adds nothing.
    async fn read_added_texts(
        &self,
        fix: &FollowedFix,
        run: &mut VerifierRun,
    ) -> Option<Vec<String>> {
        let (Some((owner, name)), Some(number)) = (
            fix.repository_name(),
            fix.pull_request_number.filter(|number| *number != 0),
        ) else {
            return Some(Vec::new());
        };
        let github_app = self.github_app.clone()?;
        let token = self.token_for(fix, run).await?;
        match github_app
            .pull_request_file_patches(token, &owner, &name, number)
            .await
        {
            Ok(Some(patches)) => Some(read_added_quoted_text(&patches).texts),
            // GitHub no longer knows the pull request: it adds nothing.
            Ok(None) => Some(Vec::new()),
            Err(error) => {
                tracing::debug!(
                    "Fix verification: could not read the diff of fix pull request {}: {error}",
                    fix.id
                );
                None
            }
        }
    }

    /// What the fix adds that the week before the merge did not carry, and how many spans and
    /// logs the service sent then (`readBaseline`).
    async fn read_telemetry_baseline(
        &self,
        project_id: Uuid,
        target: &TelemetryTarget,
        texts: &[String],
        merged_at: DateTime<Utc>,
    ) -> Result<TelemetryFixBaseline, String> {
        let from = merged_at - Duration::days(TELEMETRY_FIX_THRESHOLDS.baseline_days);
        let window = FixTelemetryWindow {
            project_id,
            service_id: target.service_id,
            from,
            to: merged_at,
            version: None,
        };
        let kinds = kinds_of(&target.signals);
        let (seen_before, counts) =
            tokio::join!(self.telemetry.find_texts(&window, &kinds, texts), async {
                match target.service_id {
                    Some(_) => self.telemetry.count_signals(&window, &target.signals).await,
                    None => Ok(TelemetrySignalCounts::default()),
                }
            });
        let (seen_before, counts) = (seen_before?, counts?);
        let seen: Vec<&str> = seen_before
            .iter()
            .map(|arrival| arrival.text.as_str())
            .collect();
        Ok(TelemetryFixBaseline {
            service_id: target.service_id.map(|id| id.to_string()),
            signals: target.signals.clone(),
            candidates: texts
                .iter()
                .filter(|text| !seen.contains(&text.as_str()))
                .cloned()
                .collect(),
            span_count: counts.spans,
            log_count: counts.logs,
            insight_id: target.insight_id.map(|id| id.to_string()),
            from: to_iso(from),
            to: to_iso(merged_at),
        })
    }

    /// The deployed fix's telemetry (`readSinceDeploy`): which of the texts it adds arrived - in
    /// the deploy's version when the service's telemetry names it, else from the rollout grace
    /// on - and how many spans and logs the service sent since the rollout grace, whatever
    /// version sent them: a broken exporter sends none.
    async fn read_telemetry_since_deploy(
        &self,
        project_id: Uuid,
        baseline: &TelemetryFixBaseline,
        service_id: Option<Uuid>,
        shipped: &ShippedFix,
        now: DateTime<Utc>,
    ) -> Result<(Vec<TelemetryArrival>, Option<TelemetrySignalCounts>), String> {
        let version = self
            .version_to_read(project_id, service_id, shipped, now)
            .await?;
        let arrivals_window = FixTelemetryWindow {
            project_id,
            service_id,
            from: since_deploy_window_start(shipped, version.as_deref()),
            to: now,
            version,
        };
        let counts_window = FixTelemetryWindow {
            project_id,
            service_id,
            from: since_deploy_window_start(shipped, None),
            to: now,
            version: None,
        };
        let kinds = kinds_of(&baseline.signals);
        let (arrivals, counts) = tokio::join!(
            self.telemetry
                .find_texts(&arrivals_window, &kinds, &baseline.candidates),
            async {
                match service_id {
                    Some(_) => self
                        .telemetry
                        .count_signals(&counts_window, &baseline.signals)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            }
        );
        Ok((arrivals?, counts?))
    }

    /// An instrumentation fix was asked for by an inconclusive investigation of an incident or an
    /// alert: its feed says whether the telemetry the investigation was missing now arrives
    /// (`postVerdict`).
    async fn post_telemetry_verdict(
        &self,
        fix: &FollowedFix,
        verdict: &GuardedFixProductionVerdict,
    ) -> Result<(), AiError> {
        let Some(fix_run) = self.read_run(fix).await? else {
            return Ok(());
        };
        let (kind, subject_id) = match (fix_run.incident_id, fix_run.alert_id) {
            (Some(incident_id), _) => (RecurrenceSubjectKind::Incident, incident_id),
            (None, Some(alert_id)) => (RecurrenceSubjectKind::Alert, alert_id),
            (None, None) => return Ok(()),
        };
        let is_verified = verdict.verdict.status == FixProductionStatus::Verified;
        let lead = if is_verified {
            "✅ **The telemetry OneUptime AI added is arriving:** "
        } else if verdict.side_effect_regressed {
            "⚠️ **OneUptime AI's telemetry fix caused collateral regressions in production:** "
        } else {
            "⚠️ **OneUptime AI's telemetry fix stopped the service's telemetry:** "
        };
        let pull_request =
            pull_request_link(fix.pull_request_number, fix.pull_request_url.as_deref());
        post_note(
            &self.db,
            fix.id,
            fix.project_id,
            kind,
            subject_id,
            if is_verified {
                VERIFIED_NOTE_COLOR
            } else {
                REGRESSED_NOTE_COLOR
            },
            FeedMarkdown::template(
                &[lead, " ", ""],
                &[
                    MarkdownArg::Text(&verdict.verdict.summary),
                    MarkdownArg::Markdown(&pull_request),
                ],
            ),
        )
        .await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "telemetry_fix_tests.rs"]
mod coverage_tests;
