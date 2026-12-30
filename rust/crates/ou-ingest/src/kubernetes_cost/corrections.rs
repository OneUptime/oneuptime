//! A later reading of a window: a Kubecost that reads the cloud's bill prices an hour again about
//! two days after it, and its agent sends the hour as it then stands. The table is only added to
//! and every page sums it, so what changed is stored as rows of their own, in costs only.

use super::rows::{CostEngine, CostRow, Costs, Names, Report};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// A difference below this is the rounding of a sum: a hundred millionth of a cent.
pub(super) const SMALLEST_CHANGE: f64 = 1e-9;

/// When a window begins and ends, as the table's times are written.
type Window = (String, String);

/// What a window holds of one container: the sums of its first reading and of what was changed
/// since.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StoredCosts {
    its_window: Window,
    names: Names,
    node: String,
    provider: String,
    its_labels: BTreeMap<String, String>,
    /// The engine that priced its first reading; empty from an agent that did not say.
    priced_by: String,
    priced_by_service: String,
    costs: Costs,
}

/// The rows that bring the windows of a later `reading` in line with it, given what they hold.
///
/// A container a window does not hold is stored whole. One the reading leaves out stays as it is:
/// a reading short of a container says nothing of what it cost. A window that holds nothing, or
/// that another engine priced, is left alone.
pub(super) fn corrected(
    report: &Report,
    reading: Vec<CostRow>,
    held: Vec<StoredCosts>,
) -> Vec<CostRow> {
    let mut windows: BTreeMap<Window, (Vec<CostRow>, BTreeMap<Names, StoredCosts>)> =
        BTreeMap::new();
    for row in reading {
        let window = windows.entry(row.window_text()).or_default();
        window.0.push(row);
    }
    for costs in held {
        if let Some(window) = windows.get_mut(&costs.its_window) {
            window.1.insert(costs.names.clone(), costs);
        }
    }
    let mut rows = Vec::new();
    for ((begins, _), (reading, held)) in windows {
        if held.is_empty() {
            // Routine: a restarted agent reads hours again that it never sent.
            tracing::debug!(
                cluster = report.cluster.id,
                window = begins,
                "a later reading of a window with no first reading"
            );
            continue;
        }
        if let Some(reason) = left_alone(&report.engine, &held) {
            tracing::warn!(
                cluster = report.cluster.id,
                window = begins,
                "a later reading of a cluster's costs was not brought in: {reason}"
            );
            continue;
        }
        let mut read = BTreeSet::new();
        for row in reading {
            // One row a container, as its agent sends.
            if !read.insert(row.names.clone()) {
                continue;
            }
            match held.get(&row.names) {
                Some(held) => rows.extend(change(row, held)),
                None => rows.push(row),
            }
        }
    }
    rows
}

/// Why a window that holds costs is not corrected.
fn left_alone(engine: &CostEngine, held: &BTreeMap<Names, StoredCosts>) -> Option<String> {
    if engine.name.is_empty() {
        return Some("it does not say which engine priced it".to_string());
    }
    let other = held.values().find(|costs| {
        !costs.priced_by.is_empty()
            && (costs.priced_by != engine.name || costs.priced_by_service != engine.service)
    })?;
    Some(format!(
        "{} {} priced the window, {} {} the reading",
        other.priced_by, other.priced_by_service, engine.name, engine.service
    ))
}

/// The row that makes of what is `held` what `row` says; none when it says the same.
fn change(row: CostRow, held: &StoredCosts) -> Option<CostRow> {
    let mut changes = row.costs;
    for (change, held) in changes.iter_mut().zip(&held.costs) {
        *change -= held;
        if change.abs() < SMALLEST_CHANGE {
            *change = 0.0;
        }
    }
    if changes.iter().all(|change| *change == 0.0) {
        return None;
    }
    Some(CostRow {
        node: held.node.clone(),
        provider_id: held.provider.clone(),
        labels: held.its_labels.clone(),
        // The first reading's: no count, average or peak sees this row.
        usage: Default::default(),
        costs: changes,
        is_adjustment: true,
        ..row
    })
}
