//! Tables of a device by their rows, each read whole or not at all.

use super::*;
use tokio::time::{timeout_at, Instant as Deadline};

/// The numbers that name a row.
pub(super) type RowIndex = Vec<u32>;

/// What the columns of one row hold.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(super) struct Row(BTreeMap<u32, SnmpValue>);

impl Row {
    pub(super) fn number(&self, column: u32) -> Option<i64> {
        match self.0.get(&column)? {
            SnmpValue::Integer(number) => Some(*number),
            value => value.as_u64().and_then(|number| i64::try_from(number).ok()),
        }
    }

    /// A text without what a module's memory is padded with: spaces, zeros and noise.
    pub(super) fn text(&self, column: u32) -> Option<String> {
        let text: String = match self.0.get(&column)? {
            SnmpValue::OctetString(bytes) => bytes
                .iter()
                .map(|byte| match byte {
                    0x20..=0x7e => char::from(*byte),
                    _ => ' ',
                })
                .collect(),
            value => value.to_display_string(),
        };
        let text: String = text.trim().chars().take(100).collect();
        (!text.is_empty()).then_some(text)
    }

    /// The word that a number stands for.
    pub(super) fn word(&self, column: u32, words: &[(i64, &'static str)]) -> Option<&'static str> {
        let number = self.number(column)?;
        let word = words.iter().find(|(of, _)| *of == number);
        word.map(|(_, word)| *word)
    }

    /// A count, which the Fibre Alliance's tables hold as octets, the highest one first.
    pub(super) fn count(&self, column: u32) -> Option<u64> {
        let Some(octets) = self.octets(column) else {
            return self.0.get(&column)?.as_u64();
        };
        let (padding, count) = octets.split_at(octets.len().saturating_sub(8));
        let is_count = !count.is_empty() && padding.iter().all(|octet| *octet == 0);
        is_count.then(|| {
            count
                .iter()
                .fold(0, |count, octet| (count << 8) | u64::from(*octet))
        })
    }

    pub(super) fn octets(&self, column: u32) -> Option<&[u8]> {
        match self.0.get(&column)? {
            SnmpValue::OctetString(bytes) => Some(bytes),
            _ => None,
        }
    }

    pub(super) fn oid(&self, column: u32) -> Option<&str> {
        match self.0.get(&column)? {
            SnmpValue::ObjectIdentifier(oid) => Some(oid),
            _ => None,
        }
    }
}

/// Some columns of a table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(super) struct Rows(BTreeMap<RowIndex, Row>);

impl Rows {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many cells there are.
    pub(super) fn size(&self) -> usize {
        self.0.values().map(|row| row.0.len()).sum()
    }

    pub(super) fn get(&self, index: &[u32]) -> Option<&Row> {
        self.0.get(index)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&RowIndex, &Row)> {
        self.0.iter()
    }

    /// The rows whose index begins with `first`.
    pub(super) fn under(&self, first: u32) -> impl Iterator<Item = (&RowIndex, &Row)> {
        self.0
            .range(vec![first]..)
            .take_while(move |(index, _)| index.first() == Some(&first))
    }

    /// Takes in other columns of the same table.
    pub(super) fn join(&mut self, other: &Self) {
        for (index, row) in &other.0 {
            let cells = row.0.iter().map(|(column, value)| (*column, value.clone()));
            self.0.entry(index.clone()).or_default().0.extend(cells);
        }
    }

    /// Takes in the cells of `table` among `varbinds`.
    pub(super) fn put(&mut self, table: &str, varbinds: Vec<SnmpVarbind>) {
        for varbind in varbinds {
            let cell = varbind.oid.strip_prefix(table);
            let Some(cell) = cell.and_then(|cell| cell.strip_prefix(".1.")) else {
                continue;
            };
            let numbers: Result<RowIndex, _> = cell.split('.').map(str::parse).collect();
            if let Some((column, index)) = numbers.as_deref().ok().and_then(<[u32]>::split_first) {
                let row = self.0.entry(index.to_vec()).or_default();
                row.0.insert(*column, varbind.value);
            }
        }
    }
}

/// Why a table was not read. Nobody gets what was read of it before: it is not the table.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(super) enum NotRead {
    /// The device did not answer, or not in time.
    #[error("{0}")]
    Lost(String),
    /// The device answered that it does not give this.
    #[error("{0}")]
    Refused(String),
    #[error("The device reports more than {max_rows} rows in {table}, more than OneUptime reads")]
    TooLong { table: String, max_rows: usize },
}

impl From<(String, bool)> for NotRead {
    fn from((cause, _): (String, bool)) -> Self {
        if is_refusal(&cause) {
            Self::Refused(cause)
        } else {
            Self::Lost(cause)
        }
    }
}

/// Reads of tables that share the time they may take.
pub(super) struct TableReads<'a> {
    session: &'a mut SnmpSession,
    timeout: Duration,
    cells_at_once: usize,
    deadline: Deadline,
}

impl<'a> TableReads<'a> {
    pub(super) fn new(
        session: &'a mut SnmpSession,
        config: &SnmpPollConfig,
        budget: Duration,
    ) -> Self {
        Self {
            session,
            timeout: config.timeout,
            cells_at_once: config.get_chunk_size.max(1),
            deadline: Deadline::now() + budget,
        }
    }

    pub(super) async fn columns(
        &mut self,
        table: &str,
        columns: &[u32],
        max_rows: usize,
    ) -> Result<Rows, NotRead> {
        let mut rows = Rows::default();
        for column in columns {
            let root = format!("{table}.1.{column}");
            let session = &mut *self.session;
            let walk = session.walk_subtree_with_truncation(&root, max_rows, self.timeout, 25);
            let walked = timeout_at(self.deadline, walk).await;
            let (varbinds, is_cut) = walked.map_err(|_| out_of_time())??;
            if is_cut {
                let table = table.to_string();
                return Err(NotRead::TooLong { table, max_rows });
            }
            rows.put(table, varbinds);
        }
        Ok(rows)
    }

    /// The same of a table that adds something: empty for a device that does not give it.
    pub(super) async fn columns_if_any(
        &mut self,
        table: &str,
        columns: &[u32],
        max_rows: usize,
    ) -> Result<Rows, NotRead> {
        match self.columns(table, columns, max_rows).await {
            Err(NotRead::Refused(_) | NotRead::TooLong { .. }) => Ok(Rows::default()),
            read => read,
        }
    }

    /// These columns of these rows. A cell that the device does not have is left out.
    pub(super) async fn cells(
        &mut self,
        table: &str,
        columns: &[u32],
        rows: &[&RowIndex],
    ) -> Result<Rows, NotRead> {
        let mut asked: Vec<String> = Vec::with_capacity(rows.len() * columns.len());
        for row in rows {
            let numbers: Vec<String> = row.iter().map(u32::to_string).collect();
            let row = numbers.join(".");
            asked.extend(
                columns
                    .iter()
                    .map(|column| format!("{table}.1.{column}.{row}")),
            );
        }
        let mut cells = Rows::default();
        for asked in asked.chunks(self.cells_at_once) {
            let get = self.session.get_scalars(asked, self.timeout);
            let read = timeout_at(self.deadline, get).await;
            cells.put(table, read.map_err(|_| out_of_time())??);
        }
        Ok(cells)
    }
}

fn out_of_time() -> NotRead {
    NotRead::Lost("SNMP table walk exceeded its time budget before this table was read".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_time_returns_lost_budget_reason() {
        assert!(matches!(
            out_of_time(),
            NotRead::Lost(msg) if msg.contains("exceeded its time budget")
        ));
    }
}
