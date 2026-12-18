//! A probe's syslog batch, held to the logs budgets of the projects its lines
//! are for (Node's `ProbeSyslogIngestService.admitProjects`).
//!
//! A probe forwards what a network hears, for the devices of any number of
//! projects, so a batch is decided project by project. A probe cannot usefully
//! be refused: a project over its daily logs budget has its share dropped, and
//! counted as dropped, and no per-second rate applies. No ingestion key sent
//! it, so only the project's budget counts it, and those of the teams that own
//! the devices and of the labels on them.

use ou_telemetry::auth::{BatchCount, BudgetSignal, IngestionBudgetGate};
use ou_telemetry::batch_meter::BatchMeter;
use serde_json::Value;
use std::collections::BTreeMap;

/// What a device with no name is called, and what is kept for no device
/// (`DEFAULT_SERVICE_NAME`).
const UNNAMED_DEVICES: &str = "network-devices";

/// A batch's rows that may be stored, and what they count once they are.
#[derive(Debug)]
pub struct HeldBatch<'a> {
    /// The rows each project has room for, in the batch's order.
    pub rows: Vec<Value>,
    meters: Vec<BatchMeter<'a>>,
}

impl<'a> HeldBatch<'a> {
    /// Counts each project's share of `rows` against its budgets, and leaves
    /// out what is over one.
    pub async fn of(gate: &'a dyn IngestionBudgetGate, rows: Vec<Value>) -> HeldBatch<'a> {
        let text = |row: &Value, field: &str| -> String {
            row[field].as_str().unwrap_or_default().to_string()
        };
        // A project's share is the lines its devices sent.
        let mut shares: BTreeMap<String, u64> = BTreeMap::new();
        for row in &rows {
            let line = row["body"].as_str().map_or(0, str::len);
            *shares.entry(text(row, "projectId")).or_default() +=
                u64::try_from(line).unwrap_or(u64::MAX);
        }
        let mut meters: BTreeMap<String, BatchMeter<'a>> = BTreeMap::new();
        for (project_id, bytes) in shares {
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
        let rows = rows
            .into_iter()
            .filter(|row| {
                let Some(meter) = meters.get_mut(&text(row, "projectId")) else {
                    return false;
                };
                let name = row["attributes"]["networkDevice.name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(UNNAMED_DEVICES);
                let device = meter.admit(
                    &text(row, "primaryEntityId"),
                    &text(row, "primaryEntityType"),
                    name,
                    1,
                );
                if let Some(device) = device {
                    meter.record_row(device, None, row);
                }
                device.is_some()
            })
            .collect();
        HeldBatch {
            rows,
            meters: meters.into_values().collect(),
        }
    }

    /// Settles what each project counted to the rows it stored: to none when
    /// the batch could not be, as the probe sends it again.
    pub async fn settle(self, is_stored: bool) {
        for meter in self.meters {
            meter.settle(is_stored).await;
        }
    }
}
