//! How much one poll reads of a device. What it is asked for and what the device answers are both
//! up to people whom the probe does not know, and it polls the devices of many at the same time.

use super::*;
use crate::monitors::answers_memory;

/// How many tables OneUptime lets a device have, and how many columns and rows each of them
/// (`MAX_EFFECTIVE_TABLES_PER_DEVICE`, `MAX_COLUMNS_PER_TABLE`, `MAX_SNMP_TABLE_MAX_ROWS`).
const MAX_TABLES: usize = 20;
const MAX_COLUMNS: usize = 20;
const MAX_ROWS: usize = 250;

/// What the answers to one poll may take in memory, in MB. Those of a switch with thousands of
/// ports, and with all that is connected to them, take a third of it.
const MAX_ANSWERS_MB: usize = 64;

/// The tables that the poll `config` asks for.
pub(super) fn tables_to_walk(config: &Value) -> Vec<SnmpPollTable> {
    let tables = config.get("tables").and_then(Value::as_array);
    let tables = tables.into_iter().flatten().filter_map(table_to_walk);
    tables.take(MAX_TABLES).collect()
}

fn table_to_walk(table: &Value) -> Option<SnmpPollTable> {
    let key = table.get("key").and_then(Value::as_str)?.trim();
    let max_rows = table.get("maxRows").and_then(Value::as_u64);
    let max_rows = max_rows.and_then(|rows| usize::try_from(rows).ok());
    (!key.is_empty()).then(|| SnmpPollTable {
        key: key.to_string(),
        column_oids: columns_of(table, "columnOids"),
        label_oids: columns_of(table, "labelOids"),
        max_rows: max_rows
            .filter(|rows| *rows > 0)
            .map_or_else(default_table_max_rows, |rows| rows.min(MAX_ROWS)),
    })
}

/// The columns that `field` lists, each once.
fn columns_of(table: &Value, field: &str) -> Vec<String> {
    let mut columns: Vec<String> = Vec::new();
    let listed = table.get(field).and_then(Value::as_array);
    for column in listed.into_iter().flatten().filter_map(Value::as_str) {
        let column = column.trim().trim_start_matches('.');
        if columns.len() == MAX_COLUMNS {
            break;
        }
        if !column.is_empty() && columns.iter().all(|known| known != column) {
            columns.push(column.to_string());
        }
    }
    columns
}

/// What the answers to one poll take in memory so far.
#[derive(Debug, Clone, Default)]
pub(super) struct AnswersRead {
    bytes: usize,
    /// How long the poll has waited for the memory. That is no time of the device's.
    pub(super) waited: Duration,
}

impl AnswersRead {
    /// Counts `answer`. When the answers to other checks hold the memory that it needs, it waits
    /// up to `longest` for it.
    ///
    /// # Errors
    /// When there is none, or when the device answers more than OneUptime reads of one.
    pub(super) async fn take(
        &mut self,
        answer: &SnmpMessage,
        longest: Duration,
    ) -> Result<(), (String, bool)> {
        const MIB: usize = 1024 * 1024;
        self.bytes += answer.varbinds.iter().map(bytes_of).sum::<usize>();
        if self.bytes > MAX_ANSWERS_MB * MIB {
            let cause = format!(
                "The device's answers take more than {MAX_ANSWERS_MB} MB of memory, which is more \
                 than OneUptime reads of one. Ask it for fewer tables, columns or OIDs."
            );
            return Err((cause, false));
        }
        // Few devices have much more to answer, so it waits for little more than it needs now.
        if answers_memory::hold(self.bytes, self.bytes + MIB).is_ok() {
            return Ok(());
        }
        let waits_since = Instant::now();
        let is_there = answers_memory::wait_for_it(longest).await;
        self.waited += waits_since.elapsed();
        if is_there {
            return Ok(());
        }
        let cause = "The probe had no memory left to read the answer.";
        Err((cause.to_string(), false))
    }
}

fn bytes_of(varbind: &SnmpVarbind) -> usize {
    let value = match &varbind.value {
        SnmpValue::OctetString(octets)
        | SnmpValue::Opaque(octets)
        | SnmpValue::Unknown(_, octets) => octets.len(),
        SnmpValue::ObjectIdentifier(oid) => oid.len(),
        _ => 0,
    };
    size_of::<SnmpVarbind>() + varbind.oid.len() + value
}
