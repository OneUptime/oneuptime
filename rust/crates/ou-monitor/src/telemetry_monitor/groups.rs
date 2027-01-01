//! What the checks of the Logs and Traces monitors with "Group By" have in common: what a group
//! is, how many of them one check reads, and which ones when there are more.

use super::step_memory::StepMemory;
use super::{json_u64, TelemetryMonitorEvaluator};
use crate::criteria::LeftOut;
use crate::evaluator::EvaluationError;
use crate::infra_scoping::{attribute_of_row, ch_in_list, ch_quote};
use serde_json::{Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// The most groups one check reads of those that sent something, and of those that went silent.
/// What people watch does not come in such numbers: more of them are made by an attribute that
/// tells single requests or visitors apart.
pub(super) const MAX_GROUPS: usize = 10_000;

/// How many groups one statement names. ClickHouse takes a statement of 256 KiB, and the filters
/// of the monitor have to fit into it as well.
pub(super) const MAX_NAMED: usize = 5_000;

/// As much of a value as a group is told apart by.
fn of_group(value: &str) -> String {
    format!("substringUTF8({value}, 1, 256)")
}

/// A monitor with "Group By".
#[derive(Debug, Clone, Copy)]
pub(super) struct GroupedMonitor<'a> {
    pub(super) project_id: Uuid,
    pub(super) monitor_id: Uuid,
    pub(super) step: &'a Map<String, Value>,
    /// The attributes that its groups are made by.
    pub(super) group_by: &'a [String],
}

impl GroupedMonitor<'_> {
    /// What a log or a span has for each of the attributes, itself or by its resource.
    pub(super) fn values(&self) -> Vec<String> {
        let values = self.group_by.iter();
        values
            .map(|key| of_group(&attribute_of_row("attributes", key)))
            .collect()
    }

    /// What a log has for each of the attributes itself, as one array.
    pub(super) fn own_values(&self) -> String {
        let values = self.group_by.iter();
        let values = values.map(|key| of_group(&format!("attributes[{}]", ch_quote(key))));
        format!("[{}]", values.collect::<Vec<_>>().join(", "))
    }

    /// [`Self::values`] as the columns of a statement.
    pub(super) fn columns(&self) -> String {
        let values = self.values().into_iter().enumerate();
        let columns = values.map(|(index, value)| format!("{value} AS __group_{index}"));
        columns.collect::<Vec<_>>().join(", ")
    }

    /// The names of [`Self::columns`].
    pub(super) fn aliases(&self) -> String {
        let aliases = (0..self.group_by.len()).map(|index| format!("__group_{index}"));
        aliases.collect::<Vec<_>>().join(", ")
    }

    /// What the group that a row is about has for each of the attributes.
    pub(super) fn values_of(&self, row: &Value) -> Vec<String> {
        let columns = (0..self.group_by.len()).map(|index| row.get(format!("__group_{index}")));
        columns
            .map(|value| {
                value
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }

    /// The labels of the group that a row is about, as they are in it.
    fn labels_in<'a>(&'a self, row: &'a Value) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.group_by
            .iter()
            .enumerate()
            .filter_map(move |(index, key)| {
                let value = row.get(format!("__group_{index}"))?.as_str()?;
                Some((key.as_str(), value))
            })
    }

    /// The labels of the group with these values.
    pub(super) fn labels(&self, values: &[String]) -> Map<String, Value> {
        let labels = self.group_by.iter().cloned();
        let values = values.iter().map(|value| Value::String(value.clone()));
        labels.zip(values).collect()
    }

    /// The fingerprint of a group, made of [`Self::columns`] by ClickHouse as
    /// `compute_series_fingerprint` makes it of its labels.
    fn fingerprint(&self) -> String {
        let mut attributes: Vec<(&String, usize)> = self.group_by.iter().zip(0..).collect();
        attributes.sort_unstable();
        attributes.dedup_by_key(|(key, _)| *key);
        let parts = attributes.iter().enumerate().map(|(place, (key, index))| {
            let between = if place == 0 { "" } else { "|" };
            let name = ch_quote(&format!("{between}{key}="));
            format!("{name}, __group_{index}")
        });
        let text = parts.collect::<Vec<_>>().join(", ");
        format!("lower(hex(substring(SHA256(concat({text})), 1, 8)))")
    }

    /// What an order begins with that has the groups of these fingerprints before all others.
    fn before_others(&self, fingerprints: &[String]) -> String {
        let named = ch_in_list(fingerprints);
        format!("{} IN ({named}) DESC, ", self.fingerprint())
    }
}

/// The groups that a statement found.
#[derive(Debug)]
pub(super) struct FoundGroups {
    pub(super) rows: Vec<Value>,
    /// The series that something is open for and that the statement could not name.
    pub(super) not_named: Vec<String>,
}

/// What a row says of all groups of its kind, such as how many there are.
pub(super) fn of_all(row: Option<&Value>, field: &str) -> u64 {
    json_u64(row.and_then(|row| row.get(field))).unwrap_or(0)
}

/// What a check leaves out that lists `listed` of `count` groups. Something is open for the
/// series of `open`: it stays open for those that are not listed.
pub(super) fn left_out(
    count: u64,
    listed: &[Value],
    open: impl IntoIterator<Item = String>,
) -> LeftOut {
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    let count = count.saturating_sub(listed.len());
    let listed = listed.iter();
    let listed: HashSet<&str> = listed
        .filter_map(|group| group.get("fingerprint")?.as_str())
        .collect();
    let open = open.into_iter();
    LeftOut {
        judged: None,
        count,
        open: open
            .filter(|series| !listed.contains(series.as_str()))
            .collect(),
    }
}

impl TelemetryMonitorEvaluator {
    /// The groups that a statement finds. Each of them says in `totalGroupCount` how many there
    /// are of its kind. When that is more than one check reads, the statement is asked once more,
    /// for those first that something is open for: they are judged on every check, and so their
    /// incidents stay open while they fail and resolve once they do not.
    ///
    /// `statement` is given what its order is to begin with.
    pub(super) async fn read_groups(
        &self,
        of: &GroupedMonitor<'_>,
        statement: impl Fn(&str) -> String,
        memory: &mut StepMemory,
    ) -> Result<FoundGroups, EvaluationError> {
        let rows = self.query_rows(&statement("")).await?;
        let labels = rows.iter().flat_map(|row| of.labels_in(row));
        memory.hold_answer((rows.len(), 0), labels).await?;
        let most = u64::try_from(MAX_GROUPS).unwrap_or(u64::MAX);
        let is_of_more = |row: &Value| of_all(Some(row), "totalGroupCount") > most;
        if !rows.iter().any(is_of_more) {
            return Ok(FoundGroups {
                rows,
                not_named: Vec::new(),
            });
        }
        let open = self.series_acted_on((of.project_id, of.monitor_id), of.step);
        let mut open: Vec<String> = open.await?.into_iter().collect();
        open.sort_unstable();
        let not_named = open.split_off(open.len().min(MAX_NAMED));
        let rows = if open.is_empty() {
            rows
        } else {
            self.query_rows(&statement(&of.before_others(&open)))
                .await?
        };
        Ok(FoundGroups { rows, not_named })
    }

    /// The series of a monitor that something depends on: those with an incident or alert open,
    /// and those it keeps its status for.
    pub(super) async fn series_acted_on(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        step: &Map<String, Value>,
    ) -> Result<HashSet<String>, EvaluationError> {
        let records = self.evaluator.records();
        let open = records.series_with_open_records(project_id, monitor_id);
        let mut series = open.await?;
        let behind_status = self.evaluator.read_series_behind_status(monitor_id, step);
        series.extend(behind_status.await?);
        Ok(series)
    }
}
