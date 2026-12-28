//! A probe's syslog batch, held to the logs budgets of the projects its logs
//! are for (Node's `ProbeSyslogIngestService.admitProjects`).
//!
//! A probe forwards what a network hears, for the devices of any number of
//! projects, so a batch is decided project by project. A probe cannot usefully
//! be refused: a project over its daily logs budget has its share dropped, and
//! counted as dropped, and no per-second rate applies. No ingestion key sent
//! it, so only the project's budget counts it, and those of the teams that own
//! the services its logs are filed under and of the labels on them.

use ou_telemetry::auth::{BatchCount, BudgetSignal, IngestionBudgetGate};
use ou_telemetry::batch_meter::{BatchMeter, MeteredResource};
use serde_json::Value;
use std::collections::BTreeMap;

/// What each project's admitted logs of a batch count, once they are stored.
#[derive(Debug)]
pub struct HeldBatch<'a> {
    /// The meter of each project whose share was admitted.
    meters: BTreeMap<String, BatchMeter<'a>>,
}

impl<'a> HeldBatch<'a> {
    /// Counts each project's share of a batch - each log's project and what it counts
    /// (`getCountedBytes`), in `shares` - against its budgets. A project over its daily logs
    /// budget has its share dropped: none of its logs is admitted. A budget that cannot be
    /// read admits its share, uncounted.
    pub async fn of(
        gate: &'a dyn IngestionBudgetGate,
        shares: impl IntoIterator<Item = (String, u64)>,
    ) -> HeldBatch<'a> {
        let mut totals: BTreeMap<String, u64> = BTreeMap::new();
        for (project_id, bytes) in shares {
            let total = totals.entry(project_id).or_default();
            *total = total.saturating_add(bytes);
        }
        let mut meters = BTreeMap::new();
        for (project_id, bytes) in totals {
            let admitted = gate
                .admit_or_drop(&project_id, "", BudgetSignal::Logs, bytes)
                .await;
            if let Ok(charge) = admitted {
                let counted = BatchCount { bytes, charge };
                let meter =
                    BatchMeter::for_batch(gate, &project_id, BudgetSignal::Logs, &counted).await;
                meters.insert(project_id, meter);
            }
        }
        HeldBatch { meters }
    }

    /// Whether `project_id`'s share was admitted.
    pub fn is_admitted(&self, project_id: &str) -> bool {
        self.meters.contains_key(project_id)
    }

    /// Offers one log of `project_id`, filed under the resource `id` of `kind` called `name`
    /// (`TelemetryIngestAttribution.admitResource`): what to count its row on, or `None` when
    /// it is dropped, as its project's budget, or a budget of the resource's team or labels, is
    /// used up.
    pub fn admit(
        &mut self,
        project_id: &str,
        id: &str,
        kind: &str,
        name: &str,
    ) -> Option<MeteredResource> {
        self.meters.get_mut(project_id)?.admit(id, kind, name, 1)
    }

    /// Counts a row of `project_id` that is to be stored, on what [`Self::admit`] gave.
    pub fn record_row(&mut self, project_id: &str, resource: MeteredResource, row: &Value) {
        if let Some(meter) = self.meters.get_mut(project_id) {
            meter.record_row(resource, None, row);
        }
    }

    /// Settles what each project counted to the rows it stored: to none when
    /// the batch could not be, as the probe sends it again.
    pub async fn settle(self, is_stored: bool) {
        for meter in self.meters.into_values() {
            meter.settle(is_stored).await;
        }
    }
}
