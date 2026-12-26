//! The SNMP tables of a network device: which its probe walks, what a walk read in them, and what
//! the device keeps of that (`SnmpTableListUtil`).
//!
//! A probe is told the columns to walk and sends back raw values. What they mean stays here, in the
//! definition of the table: the columns that name a row, the values that stand for "no reading", the
//! values that are healthy.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::js;
use ou_domain_core::hooks::snmp_oid_validation::validate_single_table;
use ou_network_events::device_text::readable_name;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::HashMap;
use uuid::Uuid;

mod wifi_networks;

use wifi_networks::{network_row, NetworkRow};

/// The most tables one device is walked for: 10 of its template and 10 of its own.
const MAX_TABLES_PER_DEVICE: usize = 20;
/// The rows read of a table that sets no limit.
const DEFAULT_MAX_ROWS: usize = 100;
/// The most cells a device keeps. Its tables are one column of its row, written at every walk.
pub const MAX_STORED_TABLE_CELLS: usize = 5_000;
/// The kind of a table that lists the networks of an access point.
const WIFI_NETWORKS: &str = "WifiSsid";
/// Between the parts of a row's name that is made of several columns.
const NAME_SEPARATOR: &str = " / ";
/// Why a table has no new rows when its probe is of before version 14.0.18.
const PROBE_DID_NOT_WALK_TABLES: &str = "The probe that polls this device answered its last poll \
without walking its SNMP tables. Probes released before version 14.0.18 do not walk them: update the \
probe to the latest version.";

/// The name of a row with each part of it written by `write`: a probe wrote each column by itself.
pub(crate) fn each_part_of_name(name: &str, write: impl Fn(&str) -> String) -> String {
    let parts: Vec<String> = name.split(NAME_SEPARATOR).map(write).collect();
    parts.join(NAME_SEPARATOR)
}

/// The name of a row to be read or compared, whether or not a probe wrote a part of it in hex.
pub(crate) fn readable_row(name: &str) -> String {
    each_part_of_name(name, |part| readable_name(part).into_owned())
}

/// A column of a table. What a device's page is told of it is written with the table's rows; the
/// rest says how its values are read.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SnmpTableColumn {
    oid: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    healthy_values: Vec<String>,
    #[serde(skip_serializing)]
    value_type: Option<String>,
    #[serde(default, skip_serializing)]
    value_labels: HashMap<String, String>,
    #[serde(default, skip_serializing)]
    no_reading_values: Vec<String>,
    #[serde(skip_serializing)]
    scale: Option<f64>,
    #[serde(skip_serializing)]
    offset: Option<f64>,
}

/// One value of a table: what the device sent, what is shown for it, and the number it is compared
/// and charted as.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Cell {
    raw: Value,
    display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    numeric: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_healthy: Option<bool>,
}

impl SnmpTableColumn {
    fn cell(&self, sent: Option<&Value>) -> Cell {
        let text = sent.map(text_of).unwrap_or_default();
        let raw = sent.cloned().unwrap_or_default();
        let is_healthy = (!self.healthy_values.is_empty())
            .then(|| !raw.is_null() && is_listed(&self.healthy_values, &text));
        if !raw.is_null() && is_listed(&self.no_reading_values, &text) {
            return Cell {
                raw,
                display: String::new(),
                numeric: None,
                is_healthy,
            };
        }
        let read = self.number_of(&raw);
        let adjusted = read.filter(|_| self.adjusts_numbers()).map(|number| {
            let number = number * self.scale.unwrap_or(1.0) + self.offset.unwrap_or_default();
            // 0.1 x 155 is 15.5, and not 15.500000000000002.
            (number * 1_000_000.0).round() / 1_000_000.0
        });
        let display = match (self.value_labels.get(text.trim()), adjusted) {
            (Some(label), _) => label.clone(),
            (None, Some(number)) => js::number_to_string(number),
            (None, None) => text,
        };
        Cell {
            raw,
            display,
            numeric: adjusted.or(read).map(js::json_number),
            is_healthy,
        }
    }

    /// The number a value stands for: `35 C` is 35, unless the column holds text.
    fn number_of(&self, raw: &Value) -> Option<f64> {
        if self.value_type.as_deref() == Some("Text") {
            return None;
        }
        match raw {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => leading_number(text).map(|(number, _)| number),
            _ => None,
        }
    }

    /// Whether the column names the networks of an access point.
    fn is_network_name(&self) -> bool {
        self.role.as_deref() == Some("Ssid")
    }

    fn adjusts_numbers(&self) -> bool {
        self.scale.is_some_and(|scale| scale != 1.0)
            || self.offset.is_some_and(|offset| offset != 0.0)
    }
}

/// A table as a device or its OID Collection Template defines it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTableDefinition {
    key: String,
    name: String,
    kind: String,
    columns: Vec<SnmpTableColumn>,
    #[serde(default = "default_max_rows")]
    max_rows: usize,
    /// The columns that name a row.
    #[serde(default)]
    row_label_column_oids: Vec<String>,
    /// The names are asked for by the index of each row, as their column holds far more than those.
    #[serde(default)]
    row_labels_by_index: bool,
    /// The index of a row spells its name.
    #[serde(default)]
    row_index_is_text: bool,
    /// Rows that hold nothing but a name are left out.
    #[serde(default)]
    skip_name_only_rows: bool,
}

fn default_max_rows() -> usize {
    DEFAULT_MAX_ROWS
}

/// A row as a probe sends it.
#[derive(Debug, Clone, Copy)]
struct WalkedRow<'a> {
    index: &'a str,
    values: Option<&'a Map<String, Value>>,
}

impl<'a> WalkedRow<'a> {
    fn of(sent: &'a Value) -> Option<Self> {
        let index = sent.get("index").and_then(Value::as_str)?;
        (!index.is_empty()).then(|| Self {
            index,
            values: sent.get("values").and_then(Value::as_object),
        })
    }

    fn read(&self, oid: &str) -> Option<&'a Value> {
        self.values?.get(oid)
    }
}

impl SnmpTableDefinition {
    /// A stored definition, or none when nobody could walk it.
    fn of(stored: &Value) -> Option<Self> {
        let (_, checked) = validate_single_table(stored.as_object()?, "SNMP table").ok()?;
        serde_json::from_value(checked).ok()
    }

    /// The columns whose names are asked for by index. One whose values are shown too is walked.
    fn names_read_by_index(&self) -> Vec<&str> {
        if !self.row_labels_by_index {
            return Vec::new();
        }
        self.row_label_column_oids
            .iter()
            .map(String::as_str)
            .filter(|oid| self.columns.iter().all(|column| column.oid != *oid))
            .collect()
    }

    /// What a probe is told of the table.
    fn walk_request(&self) -> Value {
        let names_read_by_index = self.names_read_by_index();
        let mut walked: Vec<&str> = Vec::new();
        let values = self.columns.iter().map(|column| &column.oid);
        for oid in self.row_label_column_oids.iter().chain(values) {
            let oid = oid.as_str();
            if !names_read_by_index.contains(&oid) && !walked.contains(&oid) {
                walked.push(oid);
            }
        }
        let mut request = Map::from_iter([
            ("key".to_string(), json!(self.key)),
            ("columnOids".to_string(), json!(walked)),
            ("maxRows".to_string(), json!(self.max_rows)),
        ]);
        if !names_read_by_index.is_empty() {
            request.insert("labelOids".to_string(), json!(names_read_by_index));
        }
        Value::Object(request)
    }

    /// What a walk read in the table, with each row under its name.
    fn snapshot(&self, result: &Value, collected_at: Option<DateTime<Utc>>) -> Value {
        let walked: HashMap<&str, WalkedRow<'_>> = result
            .get("rows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(WalkedRow::of)
            .map(|row| (row.index, row))
            .collect();
        let mut listed: Vec<WalkedRow<'_>> = Vec::new();
        let mut left_out = LeftOutRows::default();
        for row in walked.values() {
            let holds_a_value = || {
                let mut values = self
                    .columns
                    .iter()
                    .filter_map(|column| row.read(&column.oid));
                values.any(|value| !value.is_null())
            };
            if self.skip_name_only_rows && !holds_a_value() {
                continue;
            }
            if left_out.keeps(self.network_row(row)) {
                listed.push(*row);
            }
        }
        listed.sort_by(|one, other| compare_indexes(one.index, other.index));
        listed.truncate(self.max_rows);
        let rows: Vec<Value> = listed
            .iter()
            .map(|row| {
                let cells = self.columns.iter().map(|column| {
                    let cell = column.cell(row.read(&column.oid));
                    (column.oid.clone(), json!(cell))
                });
                json!({
                    "index": row.index,
                    "label": self.name_of(row, &walked),
                    "cells": Map::from_iter(cells),
                })
            })
            .collect();

        let mut snapshot = Map::from_iter([
            ("key".to_string(), json!(self.key)),
            ("name".to_string(), json!(self.name)),
            ("kind".to_string(), json!(self.kind)),
            ("columns".to_string(), json!(self.columns)),
            ("rows".to_string(), Value::Array(rows)),
        ]);
        left_out.add_to(&mut snapshot);
        if result.get("isTruncated").is_some_and(js::truthy) {
            snapshot.insert("isTruncated".to_string(), json!(true));
        }
        if let Some(cause) = failure_cause(result) {
            snapshot.insert("failureCause".to_string(), json!(cause));
        }
        if let Some(collected_at) = collected_at {
            let collected_at = collected_at.to_rfc3339_opts(SecondsFormat::Millis, true);
            snapshot.insert("collectedAt".to_string(), json!(collected_at));
        }
        Value::Object(snapshot)
    }

    /// Whether a row is a network people join. Every row of another kind of table counts as one.
    fn network_row(&self, row: &WalkedRow<'_>) -> NetworkRow {
        if self.kind != WIFI_NETWORKS {
            return NetworkRow::Joinable;
        }
        let names = self.columns.iter().find(|column| column.is_network_name());
        let name = names.map(|column| column.cell(row.read(&column.oid)).display);
        network_row(name.as_deref(), |oid| row.read(oid))
    }

    /// The name of a row: what its name columns hold, for it or for the nearest row above it, else
    /// what its index spells, else its index.
    fn name_of(&self, row: &WalkedRow<'_>, walked: &HashMap<&str, WalkedRow<'_>>) -> String {
        let mut parts: Vec<String> = Vec::new();
        for oid in &self.row_label_column_oids {
            let sent = row.read(oid).or_else(|| read_above(row.index, oid, walked));
            let text = match self.columns.iter().find(|column| column.oid == *oid) {
                Some(column) => column.cell(sent).display,
                None => sent.map(text_of).unwrap_or_default(),
            };
            if !text.trim().is_empty() {
                parts.push(text.trim().to_string());
            }
        }
        if !parts.is_empty() {
            return parts.join(NAME_SEPARATOR);
        }
        let spelled = self.row_index_is_text.then(|| text_of_index(row.index));
        spelled.flatten().unwrap_or_else(|| row.index.to_string())
    }
}

/// The rows a table of networks leaves out, counted for the device's page: it tells an access point
/// that broadcasts nothing from a walk that read no names.
#[derive(Debug, Default)]
struct LeftOutRows {
    all: u64,
    /// Those whose name column held nothing.
    blank: u64,
}

impl LeftOutRows {
    fn keeps(&mut self, row: NetworkRow) -> bool {
        self.all += u64::from(row != NetworkRow::Joinable);
        self.blank += u64::from(row == NetworkRow::Blank);
        row == NetworkRow::Joinable
    }

    fn add_to(&self, snapshot: &mut Map<String, Value>) {
        for (field, more) in [("leftOutRowCount", self.all), ("blankRowCount", self.blank)] {
            if more > 0 {
                let before = snapshot
                    .get(field)
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                snapshot.insert(field.to_string(), json!(before + more));
            }
        }
    }
}

/// The tables of a device.
#[derive(Debug, Clone)]
pub struct TablesToWalk {
    pub tables: Vec<SnmpTableDefinition>,
    /// How many the limit left out.
    pub left_out: usize,
}

/// The tables of a device: those of its OID Collection Template and then its own, which take the
/// place of a table of the same key. One that nobody could walk does not keep the others from being
/// walked.
pub fn tables_to_walk(template: &[Value], own: &[Value]) -> TablesToWalk {
    let mut tables: Vec<SnmpTableDefinition> = Vec::new();
    for table in template
        .iter()
        .chain(own)
        .filter_map(SnmpTableDefinition::of)
    {
        match tables.iter_mut().find(|known| known.key == table.key) {
            Some(known) => *known = table,
            None => tables.push(table),
        }
    }
    let left_out = tables.len().saturating_sub(MAX_TABLES_PER_DEVICE);
    tables.truncate(MAX_TABLES_PER_DEVICE);
    TablesToWalk { tables, left_out }
}

/// What a probe is told of `tables`.
pub fn to_walk_requests(tables: &[SnmpTableDefinition]) -> Vec<Value> {
    tables
        .iter()
        .map(SnmpTableDefinition::walk_request)
        .collect()
}

/// What a walk read in `tables`. A table the probe sent nothing of is not among them.
pub fn materialize_table_snapshots(
    tables: &[SnmpTableDefinition],
    results: &[Value],
    collected_at: DateTime<Utc>,
) -> Vec<Value> {
    tables
        .iter()
        .filter_map(|table| {
            let result = table_of_key(results, &table.key)?;
            Some(table.snapshot(result, Some(collected_at)))
        })
        .collect()
}

/// What a device keeps after a walk that read `current`: a table that could not be read keeps the
/// rows it had, marked with why, and one that is not defined any more goes.
pub fn merge_table_snapshots(
    tables: &[SnmpTableDefinition],
    current: &[Value],
    stored: &[Value],
) -> Value {
    let mut kept: Vec<Value> = tables
        .iter()
        .filter_map(|table| {
            let before = table_of_key(stored, &table.key);
            match (table_of_key(current, &table.key), before) {
                (Some(failed), Some(before)) if failure_cause(failed).is_some() => {
                    Some(marked_as_failed(before, failed))
                }
                (Some(read), _) => Some(read.clone()),
                (None, before) => before.cloned(),
            }
        })
        .collect();
    cut_to_what_is_stored(&mut kept);
    Value::Array(kept)
}

/// A number of a walked table to chart, and what names it. The docs give these names.
pub(crate) type TablePoint = (f64, [(&'static str, String); 6]);

/// The numbers of the tables a walk read: table by table, row by row (`SnmpTableMetricUtil`).
pub(crate) fn table_points(tables: &[Value]) -> impl Iterator<Item = TablePoint> + '_ {
    fn list<'a>(of: &'a Value, field: &str) -> &'a [Value] {
        let list = of.get(field).and_then(Value::as_array);
        list.map(Vec::as_slice).unwrap_or_default()
    }
    fn text(of: &Value, field: &str) -> String {
        let text = of.get(field).and_then(Value::as_str);
        text.unwrap_or_default().to_string()
    }
    tables.iter().flat_map(|table| {
        list(table, "rows").iter().flat_map(move |row| {
            list(table, "columns").iter().filter_map(move |column| {
                let oid = text(column, "oid");
                let number = row.get("cells")?.get(&oid)?.get("numeric")?.as_f64()?;
                Some((
                    number,
                    [
                        ("snmpTableKey", text(table, "key")),
                        ("snmpTableName", text(table, "name")),
                        ("snmpTableColumn", text(column, "name")),
                        ("snmpTableColumnOid", oid),
                        ("snmpTableRow", text(row, "label")),
                        ("snmpTableRowIndex", text(row, "index")),
                    ],
                ))
            })
        })
    })
}

/// The tables of one device: how they are defined, and what it keeps of the last walks.
#[derive(Debug)]
pub(crate) struct DeviceTables {
    pub(crate) project_id: Uuid,
    pub(crate) oid_template_id: Option<Uuid>,
    pub(crate) own: Vec<Value>,
    pub(crate) stored: Vec<Value>,
}

impl DeviceTables {
    /// What the device keeps of its tables after a poll, or none when what it has stays. What this
    /// walk read is put into `snmp`: a criteria judges that, and never what an earlier walk read.
    pub(crate) async fn take_in_walk(
        &self,
        pool: &PgPool,
        snmp: &mut Value,
        probe_walks_tables: bool,
        received_at: DateTime<Utc>,
    ) -> Result<Option<Value>, sqlx::Error> {
        if snmp.get("isOnline") == Some(&Value::Bool(false)) {
            return Ok(None);
        }
        let results = snmp.get("tableResults").and_then(Value::as_array);
        // Most devices have no table: nothing was read, nothing is stored, and nothing is looked up.
        let can_have_tables = !self.own.is_empty() || self.oid_template_id.is_some();
        if results.is_none() && self.stored.is_empty() && (probe_walks_tables || !can_have_tables) {
            return Ok(None);
        }
        let tables =
            resolve_effective_tables(pool, self.project_id, self.oid_template_id, &self.own)
                .await?;
        if tables.is_empty() {
            return Ok((!self.stored.is_empty()).then(|| json!([])));
        }
        let current = match results {
            Some(results) => materialize_table_snapshots(&tables, results, received_at),
            // The probe took this poll before the tables were added. Its next one walks them.
            None if probe_walks_tables => return Ok(None),
            None => not_walked(&tables),
        };
        let kept = merge_table_snapshots(&tables, &current, &self.stored);
        if let (true, Some(snmp)) = (results.is_some(), snmp.as_object_mut()) {
            snmp.insert("tables".to_string(), Value::Array(current));
        }
        Ok(Some(kept))
    }
}

/// The tables of a device, with those of its OID Collection Template as it is now.
pub async fn resolve_effective_tables(
    pool: &PgPool,
    project_id: Uuid,
    oid_template_id: Option<Uuid>,
    own: &[Value],
) -> Result<Vec<SnmpTableDefinition>, sqlx::Error> {
    let mut template: Option<Value> = None;
    if let Some(oid_template_id) = oid_template_id {
        let row = sqlx::query(
            r#"SELECT "tables" FROM "NetworkDeviceOidTemplate"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(oid_template_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        if let Some(row) = row {
            template = row.try_get("tables")?;
        }
    }
    let template = template.as_ref().and_then(Value::as_array);
    Ok(tables_to_walk(template.map(Vec::as_slice).unwrap_or_default(), own).tables)
}

/// `tables` after a poll by a probe that read the device and walked none of them.
fn not_walked(tables: &[SnmpTableDefinition]) -> Vec<Value> {
    let result = json!({ "failureCause": PROBE_DID_NOT_WALK_TABLES });
    tables
        .iter()
        .map(|table| {
            let mut snapshot = table.snapshot(&result, None);
            if let Some(snapshot) = snapshot.as_object_mut() {
                snapshot.insert("failureReason".to_string(), json!("ProbeDidNotWalkTables"));
            }
            snapshot
        })
        .collect()
}

fn table_of_key<'a>(tables: &'a [Value], key: &str) -> Option<&'a Value> {
    let is_wanted = |table: &&Value| table.get("key").and_then(Value::as_str) == Some(key);
    tables.iter().rfind(is_wanted)
}

fn failure_cause(table: &Value) -> Option<&str> {
    let cause = table.get("failureCause").and_then(Value::as_str);
    cause.filter(|cause| !cause.is_empty())
}

/// A stored table after a walk that could not read it. Its rows stay, but for those a walk leaves
/// out today.
fn marked_as_failed(stored: &Value, failed: &Value) -> Value {
    let mut marked = stored.as_object().cloned().unwrap_or_default();
    leave_out_networks_nobody_joins(&mut marked);
    for field in ["failureCause", "failureReason"] {
        match failed.get(field) {
            Some(value) => marked.insert(field.to_string(), value.clone()),
            None => marked.remove(field),
        };
    }
    Value::Object(marked)
}

fn leave_out_networks_nobody_joins(stored: &mut Map<String, Value>) {
    if stored.get("kind").and_then(Value::as_str) != Some(WIFI_NETWORKS) {
        return;
    }
    let columns = stored.get("columns").and_then(Value::as_array);
    let name_oid: Option<String> = columns.into_iter().flatten().find_map(|column| {
        let is_name = column.get("role").and_then(Value::as_str) == Some("Ssid");
        let oid = column.get("oid").and_then(Value::as_str)?;
        is_name.then(|| oid.to_string())
    });
    let mut left_out = LeftOutRows::default();
    if let Some(rows) = stored.get_mut("rows").and_then(Value::as_array_mut) {
        rows.retain(|row| {
            let cell = |oid: &str, part: &str| row.get("cells")?.get(oid)?.get(part);
            let name = name_oid.as_deref().map(|oid| {
                let shown = cell(oid, "display").and_then(Value::as_str);
                shown.unwrap_or_default()
            });
            left_out.keeps(network_row(name, |oid| cell(oid, "raw")))
        });
    }
    left_out.add_to(stored);
}

/// Cuts tables to what one device stores, in their order: a template's tables stay longest.
fn cut_to_what_is_stored(tables: &mut [Value]) {
    let mut cells_left = MAX_STORED_TABLE_CELLS;
    for table in tables.iter_mut().filter_map(Value::as_object_mut) {
        let columns = table.get("columns").and_then(Value::as_array);
        let cells_per_row = columns.map_or(1, |columns| columns.len().max(1));
        let Some(rows) = table.get_mut("rows").and_then(Value::as_array_mut) else {
            continue;
        };
        let rows_that_fit = cells_left / cells_per_row;
        let is_cut = rows.len() > rows_that_fit;
        rows.truncate(rows_that_fit);
        cells_left -= rows.len() * cells_per_row;
        if is_cut {
            table.insert("isTruncated".to_string(), json!(true));
        }
    }
}

fn text_of(sent: &Value) -> String {
    if sent.is_null() {
        return String::new();
    }
    js::value_to_string(sent)
}

fn is_listed(values: &[String], text: &str) -> bool {
    values.iter().any(|value| value == text.trim())
}

/// The number a text begins with, and what follows it: `-95 dBm` is -95 and `80MHz` is 80. No
/// exponent is read: `4.2e1` is 4.2 (`SnmpTableListUtil.parseNumericValue`).
pub(crate) fn leading_number(text: &str) -> Option<(f64, &str)> {
    let text = js::trim_start(text);
    let after_digits = |from: usize| {
        let digits = text.bytes().skip(from).take_while(u8::is_ascii_digit);
        from + digits.count()
    };
    let mut end = after_digits(usize::from(text.starts_with(['-', '+'])));
    if text[end..].starts_with('.') && after_digits(end + 1) > end + 1 {
        end = after_digits(end + 1);
    }
    let (number, rest) = text.split_at(end);
    let number = number.parse::<f64>().ok().filter(|n| n.is_finite())?;
    Some((number, rest))
}

/// What the nearest row above `index` holds in a column: a table can name a device once, and list
/// its parts under it.
fn read_above<'a>(
    index: &str,
    oid: &str,
    walked: &HashMap<&str, WalkedRow<'a>>,
) -> Option<&'a Value> {
    let mut index = index;
    while let Some((above, _)) = index.rsplit_once('.') {
        if let Some(value) = walked.get(above).and_then(|row| row.read(oid)) {
            return Some(value);
        }
        index = above;
    }
    None
}

/// The text an index spells: its length, and then a number for each byte. `4.67.111.114.112` is
/// `Corp`.
fn text_of_index(index: &str) -> Option<String> {
    let (length, bytes) = index.split_once('.')?;
    let bytes: Vec<u8> = bytes
        .split('.')
        .map(|byte| byte.parse().ok())
        .collect::<Option<_>>()?;
    let is_text =
        length.parse() == Ok(bytes.len()) && bytes.iter().all(|byte| *byte >= 32 && *byte != 127);
    let text = String::from_utf8(bytes).ok().filter(|_| is_text)?;
    (!text.trim().is_empty()).then_some(text)
}

/// Indexes in the order of their numbers: `2` is before `10`, and `1.9` before `1.10`.
fn compare_indexes(one: &str, other: &str) -> Ordering {
    fn numbers(index: &str) -> impl Iterator<Item = Result<u64, &str>> {
        index.split('.').map(|part| part.parse().map_err(|_| part))
    }
    numbers(one).cmp(numbers(other))
}

#[cfg(test)]
mod tests;
