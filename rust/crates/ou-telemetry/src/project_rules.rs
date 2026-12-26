//! How much is read of the rules a project sets for its telemetry - its pipelines, filters, scrub
//! rules, metric rules and model prices -, and how much memory the batches hold that run with them.

use crate::telemetry_config::ConfigReadError;
use futures::stream::BoxStream;
use futures::TryStreamExt as _;
use ou_runtime::shared_memory::{AllHeld, MemoryShare, SharedMemory};
use sqlx::postgres::PgRow;
use sqlx::Row as _;
use std::sync::Arc;
use std::time::Duration;

const MIB: usize = 1024 * 1024;

/// The most that the rows of a project's rules of one kind may have, in MB. The ten thousand that
/// are read at most fit with filters as long as they may be.
const MAX_ROWS_MB: usize = 8;

/// What a row takes beside its values.
const ROW_BYTES: usize = 128;

/// What the rules take that rows are made into, for each byte of the rows.
const BYTES_OF_A_RULE: usize = 3;

/// What a filter takes that is read for a batch, for each byte of its row.
const BYTES_OF_A_FILTER: usize = 24;

/// The most that the rules of one kind take of all projects that are kept for their next batches.
pub(crate) const MAX_KEPT_BYTES: usize = 128 * MIB;

/// What batches hold of their projects' rules: 4 MB each, and 512 MB that they share.
static OF_ALL_BATCHES: SharedMemory = SharedMemory::of_megabytes(4, 512);

/// How long a batch waits for memory that others hold.
const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// Why rules are not read that take more than `mb`.
pub(crate) fn too_large(mb: usize) -> ConfigReadError {
    ConfigReadError::TooLarge(format!(
        "they take more than {mb} MB, the most that is read"
    ))
}

/// Counts the rows of a project's rules of one kind while they are read.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct RuleRows {
    bytes: usize,
}

impl RuleRows {
    /// The rows of `found`, unless those read so far have more than [`MAX_ROWS_MB`] in all.
    pub(crate) async fn read(
        &mut self,
        mut found: BoxStream<'_, Result<PgRow, sqlx::Error>>,
    ) -> Result<Vec<PgRow>, ConfigReadError> {
        let mut rows = Vec::new();
        while let Some(row) = found.try_next().await? {
            let values = (0..row.len()).filter_map(|at| row.try_get_raw(at).ok()?.as_bytes().ok());
            self.bytes += ROW_BYTES + values.map(<[u8]>::len).sum::<usize>();
            if self.bytes > MAX_ROWS_MB * MIB {
                return Err(too_large(MAX_ROWS_MB));
            }
            rows.push(row);
        }
        Ok(rows)
    }

    /// The `rules` that the rows were made into, to keep.
    pub(crate) fn made_into<T>(self, rules: T) -> Arc<ReadRules<T>> {
        Arc::new(ReadRules {
            rules,
            bytes: self.bytes,
        })
    }
}

/// A project's rules of one kind, kept for its next batches.
#[derive(Debug, Default)]
pub(crate) struct ReadRules<T> {
    pub(crate) rules: T,
    /// What their rows had.
    bytes: usize,
}

impl<T> ReadRules<T> {
    /// What the rules take, and a batch's own copy of them.
    pub(crate) const fn memory(&self) -> usize {
        self.bytes * BYTES_OF_A_RULE
    }

    /// What they take of a batch that reads each as a filter.
    pub(crate) const fn memory_of_filters(&self) -> usize {
        self.bytes * BYTES_OF_A_FILTER
    }
}

/// The memory that a batch has for its project's rules, until it is through.
#[derive(Debug, Clone, Default)]
pub struct HeldRules {
    _memory: Option<Arc<MemoryShare>>,
}

impl HeldRules {
    /// Waits a little for `bytes`, when others hold them.
    pub(crate) async fn wait_for(bytes: usize) -> Result<Self, AllHeld> {
        let mut memory = OF_ALL_BATCHES.share();
        memory.hold(bytes, LONGEST_WAIT).await?;
        Ok(Self::of(memory))
    }

    /// `bytes`, if they are there now.
    pub(crate) fn at_once(bytes: usize) -> Result<Self, AllHeld> {
        let mut memory = OF_ALL_BATCHES.share();
        memory.hold_at_least(bytes)?;
        Ok(Self::of(memory))
    }

    fn of(memory: MemoryShare) -> Self {
        Self {
            _memory: Some(Arc::new(memory)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_batch_holds_the_memory_for_its_rules_until_it_is_through() -> Result<(), AllHeld> {
        // Only one at a time may hold as much beyond what all share.
        let all = 516 * MIB;
        let held = [
            HeldRules::wait_for(all).await?,
            HeldRules::wait_for(all).await?,
        ];
        assert_eq!(HeldRules::wait_for(all).await.err(), Some(AllHeld));
        assert_eq!(HeldRules::at_once(5 * MIB).err(), Some(AllHeld));
        // Every batch has some without asking.
        HeldRules::wait_for(4 * MIB).await?;
        drop(held);
        HeldRules::at_once(all)?;
        Ok(())
    }
}
