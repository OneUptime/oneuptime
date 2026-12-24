//! Which of the series that a monitor acts on have gone silent: read before its check is judged,
//! which cannot tell them from those that are over.

use super::*;
use crate::criteria::{series_found, SeriesFound};
use crate::infra_scoping::{metric_config_for_step, resolve_bound_resource_identifier};
use crate::silent_series::{NamedResource, Registry, SilentSeries};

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

    async fn read_silent_series(
        &self,
        of: &WindowOfStep<'_>,
        behind_status: &HashSet<String>,
    ) -> Result<Vec<SilentSeries>, EvaluationError> {
        let kind_of_monitor = of.monitor.identity.monitor_type.as_str();
        let Some(found) = series_found(kind_of_monitor, of.check) else {
            return Ok(Vec::new());
        };
        let reporting = found.read.iter();
        let reporting: HashSet<NamedResource> = reporting
            .flat_map(|one| NamedResource::all_in(kind_of_monitor, &one.labels))
            .collect();
        if reporting.is_empty() && !found.read.is_empty() {
            // Its series are about nothing that OneUptime lists.
            return Ok(Vec::new());
        }

        let mut silent = Vec::new();
        let mut asked = HashSet::new();
        for (fingerprint, gone) in self.gone_series(of, &found, behind_status).await? {
            let Some(labels) = gone.labels else {
                continue;
            };
            let mut resources = NamedResource::all_in(kind_of_monitor, &labels);
            resources.retain(|resource| !reporting.contains(resource));
            if !resources.is_empty() {
                asked.extend(resources.iter().cloned());
                silent.push((fingerprint, labels, gone.open_for, resources));
            }
        }
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let fleet = self.fleet_of(of, kind_of_monitor).await;
        let registry = Registry {
            pool: &self.pool,
            project_id: of.monitor.project_id,
            fleet: fleet.as_deref(),
        };
        let listed = registry.look_up(&asked).await?;
        let silent = silent.into_iter();
        let silent = silent.filter_map(|(fingerprint, labels, open_for, resources)| {
            let listed = |resource| listed.get(resource);
            let mut known = resources.iter().filter_map(listed);
            if known.any(|known| known.is_archived) {
                return None;
            }
            let (resource, last_heard_at) = resources.iter().find_map(|resource| {
                let known = listed(resource)?;
                Some((known.resource.clone(), known.silent_since(of.window)?))
            })?;
            Some(SilentSeries {
                fingerprint,
                labels,
                resource,
                last_heard_at,
                open_for,
            })
        });
        Ok(silent.collect())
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
