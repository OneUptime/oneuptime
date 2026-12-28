//! Which of the series that a monitor acts on have gone silent: read before its check is judged,
//! which cannot tell them from those that are over.

use super::*;
use crate::criteria::{series_found, SeriesFound};
use crate::infra_scoping::{metric_config_for_step, resolve_bound_resource_identifier};
use crate::silent_series::{
    data_watch_in_labels, data_watches_in_step, CannotRunWatch, DataWatchId, NamedResource,
    Registry, SilentReason, SilentSeries,
};

/// A check of a step, and the time whose telemetry it was read from.
pub(super) struct WindowOfStep<'a> {
    pub(super) monitor: &'a CheckedMonitor,
    pub(super) monitor_id: Uuid,
    pub(super) step: &'a Map<String, Value>,
    pub(super) check: &'a Value,
    pub(super) window: &'a MonitorEvaluationWindow,
}

/// A series that something is open for, or that the monitor has its status from, and that its
/// check did not find.
#[derive(Debug, Default)]
struct GoneSeries {
    /// `None` when only its fingerprint is known.
    labels: Option<Map<String, Value>>,
    /// The criteria whose incident or alert is open for it, and would resolve by itself.
    open_for: HashSet<String>,
}

impl PgMonitorEvaluator {
    /// Adds to what is in effect the series that have gone silent. A read that fails fails the
    /// check, and it is tried again: without the answer they would look as if they were over.
    pub(super) async fn with_silent_series(
        &self,
        in_effect: Option<CriteriaInEffect>,
        of: &WindowOfStep<'_>,
    ) -> Result<Option<CriteriaInEffect>, EvaluationError> {
        let nothing = HashSet::new();
        let behind_status = in_effect.as_ref();
        let behind_status = behind_status.map_or(&nothing, CriteriaInEffect::series_behind_status);
        let silent = self.read_silent_series(of, behind_status).await?;
        if silent.is_empty() {
            return Ok(in_effect);
        }
        let in_effect = in_effect.unwrap_or_default();
        Ok(Some(in_effect.with_silent_series(silent)))
    }

    /// Data checks or reconciliations watched by the whole step that currently stand as Could Not
    /// Run when the check read no metric readings at all. Keeps open incidents/alerts and monitor
    /// status intact for both unsegmented data checks and ungrouped reconciliations.
    pub(super) async fn step_cannot_run_for(
        &self,
        monitor: &CheckedMonitor,
        step: &Map<String, Value>,
        check: &Value,
    ) -> Result<Vec<CannotRunWatch>, EvaluationError> {
        if monitor.identity.monitor_type != monitor_type::METRICS
            || !metric_check_has_no_readings(check)
        {
            return Ok(Vec::new());
        }
        let Some(watches) = data_watches_in_step(step) else {
            return Ok(Vec::new());
        };
        let registry = Registry {
            pool: &self.pool,
            project_id: monitor.project_id,
            fleet: None,
        };
        let failed = registry.look_up_cannot_run(&watches).await?;
        if failed.len() < watches.len() {
            return Ok(Vec::new());
        }
        Ok(watches
            .into_iter()
            .filter_map(|id| failed.get(&id).cloned())
            .collect())
    }

    async fn read_silent_series(
        &self,
        of: &WindowOfStep<'_>,
        behind_status: &HashSet<String>,
    ) -> Result<Vec<SilentSeries>, EvaluationError> {
        let kind_of_monitor = of.monitor.identity.monitor_type.as_str();
        let Some(found) = series_found(kind_of_monitor, of.check) else {
            return Ok(Vec::new());
        };
        let step_watches = (kind_of_monitor == monitor_type::METRICS)
            .then(|| data_watches_in_step(of.step))
            .flatten();
        let reporting = found.read.iter();
        let reporting: HashSet<NamedResource> = reporting
            .flat_map(|one| NamedResource::all_in(kind_of_monitor, &one.labels))
            .collect();
        let any_read_data_watch = found
            .read
            .iter()
            .any(|one| data_watch_in_labels(&one.labels).is_some());
        if reporting.is_empty()
            && !found.read.is_empty()
            && step_watches.is_none()
            && !any_read_data_watch
        {
            // Its series are about nothing that OneUptime lists.
            return Ok(Vec::new());
        }

        let gone = self.gone_series(of, &found, behind_status).await?;
        if gone.is_empty() {
            return Ok(Vec::new());
        }

        let mut resource_candidates = Vec::new();
        let mut asked_resources = HashSet::new();
        let mut watch_candidates = Vec::new();
        let mut asked_watches: Vec<DataWatchId> = step_watches.clone().unwrap_or_default();

        for (fingerprint, entry) in gone {
            let label_watch = entry.labels.as_ref().and_then(data_watch_in_labels);
            if let Some(watch_id) = label_watch {
                if !asked_watches.contains(&watch_id) {
                    asked_watches.push(watch_id);
                }
                watch_candidates.push((
                    fingerprint,
                    entry.labels.unwrap_or_default(),
                    entry.open_for,
                    Some(watch_id),
                ));
                continue;
            }
            if step_watches.is_some() {
                watch_candidates.push((
                    fingerprint,
                    entry.labels.unwrap_or_default(),
                    entry.open_for,
                    None,
                ));
                continue;
            }
            let Some(labels) = entry.labels else {
                continue;
            };
            let mut resources = NamedResource::all_in(kind_of_monitor, &labels);
            resources.retain(|resource| !reporting.contains(resource));
            if !resources.is_empty() {
                asked_resources.extend(resources.iter().cloned());
                resource_candidates.push((fingerprint, labels, entry.open_for, resources));
            }
        }

        let fleet = self.fleet_of(of, kind_of_monitor).await;
        let registry = Registry {
            pool: &self.pool,
            project_id: of.monitor.project_id,
            fleet: fleet.as_deref(),
        };

        let mut out = Vec::new();
        if !asked_resources.is_empty() {
            let listed = registry.look_up(&asked_resources).await?;
            for (fingerprint, labels, open_for, resources) in resource_candidates {
                let listed = |resource| listed.get(resource);
                let mut known = resources.iter().filter_map(listed);
                if known.any(|known| known.is_archived) {
                    continue;
                }
                let Some((resource, last_heard_at)) = resources.iter().find_map(|resource| {
                    let known = listed(resource)?;
                    Some((known.resource.clone(), known.silent_since(of.window)?))
                }) else {
                    continue;
                };
                out.push(SilentSeries {
                    fingerprint,
                    labels,
                    reason: SilentReason::ResourceSilent {
                        resource,
                        last_heard_at,
                    },
                    open_for,
                });
            }
        }

        if !asked_watches.is_empty() && !watch_candidates.is_empty() {
            let failed_watches = registry.look_up_cannot_run(&asked_watches).await?;
            let step_failed: Option<CannotRunWatch> = step_watches.as_ref().and_then(|watches| {
                (watches.iter().all(|id| failed_watches.contains_key(id)))
                    .then(|| {
                        watches
                            .first()
                            .and_then(|id| failed_watches.get(id))
                            .cloned()
                    })
                    .flatten()
            });
            for (fingerprint, labels, open_for, label_watch) in watch_candidates {
                let failed = match label_watch {
                    Some(id) => failed_watches.get(&id).cloned(),
                    None => step_failed.clone(),
                };
                if let Some(watch) = failed {
                    out.push(SilentSeries {
                        fingerprint,
                        labels,
                        reason: SilentReason::CannotRun(watch),
                        open_for,
                    });
                }
            }
        }

        Ok(out)
    }

    /// The fleet that the step of an IoT monitor watches the devices of.
    async fn fleet_of(&self, of: &WindowOfStep<'_>, kind_of_monitor: &str) -> Option<String> {
        if kind_of_monitor != monitor_type::IOT_DEVICE {
            return None;
        }
        let (fleet, _) = resolve_bound_resource_identifier(
            &self.pool,
            of.monitor.project_id,
            kind_of_monitor,
            metric_config_for_step(of.step, kind_of_monitor)?,
            "fleetIdentifier",
        )
        .await;
        fleet
    }

    /// The series that the monitor acts on, and that its check neither read nor says it left out,
    /// by fingerprint.
    async fn gone_series(
        &self,
        of: &WindowOfStep<'_>,
        found: &SeriesFound,
        behind_status: &HashSet<String>,
    ) -> Result<BTreeMap<String, GoneSeries>, EvaluationError> {
        let templates = AutoResolveTemplates::of_steps(&of.monitor.steps);
        let ids = (of.monitor.project_id, of.monitor_id);
        let open = self.records.series_of_open_records(ids, &templates);
        let mut gone: BTreeMap<String, GoneSeries> = BTreeMap::new();
        for one in open.await? {
            let series = gone.entry(one.fingerprint).or_default();
            series.labels = series.labels.take().or(one.labels);
            series.open_for.extend(one.criteria_id);
        }
        for one in behind_status {
            gone.entry(one.clone()).or_default();
        }
        let read = found.read.iter().map(|one| &one.fingerprint);
        for fingerprint in read.chain(&found.left_out) {
            gone.remove(fingerprint);
        }
        if gone.values().any(|one| one.labels.is_none()) {
            let mut resources = self
                .read_resources_of_series(of.monitor_id, of.step)
                .await?;
            for (fingerprint, one) in &mut gone {
                if one.labels.is_none() {
                    let kept = resources.remove(fingerprint);
                    one.labels = kept.and_then(|labels| labels.as_object().cloned());
                }
            }
        }
        Ok(gone)
    }
}
