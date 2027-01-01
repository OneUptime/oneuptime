//! What is read of the rules a project sets for its telemetry - its pipelines, filters, scrub
//! rules, metric rules and model prices -, and how much memory the batches hold that run with them.

use crate::rule_lists::{RuleList, BYTES_OF_A_ROW};
use ou_runtime::shared_memory::{AllHeld, MemoryShare, SharedMemory};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row as _};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const MIB: usize = 1024 * 1024;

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

/// Counts the rows of a project's rules of one kind while they are read.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct RuleRows {
    bytes: usize,
    /// How many more rules are on, which are left out.
    pub(crate) left_out: usize,
}

impl RuleRows {
    /// The `columns` of the rules of `list` that are read of `project`.
    pub(crate) async fn read(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        list: &RuleList,
        columns: &str,
    ) -> Result<Vec<PgRow>, sqlx::Error> {
        let rows = sqlx::query(AssertSqlSafe(list.read_sql(columns)))
            .bind(project)
            .fetch_all(pool)
            .await?;
        let are_on: i64 = match rows.first() {
            Some(row) => row.try_get("in_all")?,
            // None is, or none of them can be read.
            None => {
                let count = sqlx::query_scalar(AssertSqlSafe(list.count_sql())).bind(project);
                count.fetch_one(pool).await?
            }
        };
        self.left_out += usize::try_from(are_on).map_or(0, |on| on.saturating_sub(rows.len()));
        for row in &rows {
            let values = (0..row.len()).filter_map(|at| row.try_get_raw(at).ok()?.as_bytes().ok());
            self.bytes += BYTES_OF_A_ROW + values.map(<[u8]>::len).sum::<usize>();
        }
        Ok(rows)
    }

    /// The `rules` that the rows were made into, to keep.
    pub(crate) fn made_into<T>(self, rules: T) -> Arc<ReadRules<T>> {
        Arc::new(ReadRules {
            rules,
            bytes: self.bytes,
            left_out: self.left_out,
        })
    }
}

/// A project's rules of one kind, kept for its next batches.
#[derive(Debug, Default)]
pub(crate) struct ReadRules<T> {
    pub(crate) rules: T,
    /// What their rows had.
    bytes: usize,
    /// How many more rules are on, which were left out.
    pub(crate) left_out: usize,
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
