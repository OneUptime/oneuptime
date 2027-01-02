//! Reads of profile samples that ask for the frames of their stacks.
//!
//! A sample may come without its frames once `ProfileStackV1` has them, stored once for all the
//! samples of a stack (#12728). What shows samples looks up the frames of those it shows. A read
//! that filters, groups, sorts or aggregates by frames has to know those of every sample: it reads
//! the samples with their frames given back.

use super::*;

/// The table of the samples.
const SAMPLE_TABLE: &str = "ProfileSampleItemV3";

/// The column of their frames.
const FRAMES: &str = "stacktrace";

impl StatementGenerator<'_> {
    /// What the rows of this table are read from, when they have to meet `query` (compiled:
    /// `conditions`) and are grouped, sorted or aggregated by `columns`.
    pub(super) fn rows_for(
        &self,
        query: &Map<String, Value>,
        conditions: &Statement,
        columns: &[&str],
    ) -> Result<Statement, ClickHouseError> {
        let mut table = Statement::new();
        table.push_identifier(&self.database);
        table.push_sql(".");
        table.push_identifier(self.table.table_name);
        let asks_for_frames = columns.contains(&FRAMES) || conditions.names(FRAMES);
        if self.table.table_name != SAMPLE_TABLE || !asks_for_frames {
            return Ok(table);
        }

        // The other conditions hold inside, too: only their samples, and the stacks of those, are
        // read, on each shard.
        let mut of_others = Map::new();
        for (column, value) in query {
            let one = Map::from_iter([(column.clone(), value.clone())]);
            if !self.to_where_statement(&one, None)?.names(FRAMES) {
                of_others.extend(one);
            }
        }
        let mut others = Statement::from_sql(" WHERE TRUE");
        others.append(&self.to_where_statement(&of_others, None)?);
        let mut rows = Statement::from_sql(
            "(SELECT * EXCEPT (frames) \
             REPLACE (if(empty(stacktrace), frames, stacktrace) AS stacktrace) FROM ",
        );
        rows.append(&table);
        rows.push_sql(
            " GLOBAL ANY LEFT JOIN (SELECT projectId, stacktraceHash, any(stacktrace) AS frames \
             FROM ",
        );
        rows.push_identifier(&self.database);
        rows.push_sql(
            ".ProfileStackV1 WHERE (projectId, stacktraceHash) GLOBAL IN \
             (SELECT projectId, stacktraceHash FROM ",
        );
        rows.append(&table);
        rows.append(&others);
        rows.push_sql(
            " AND empty(stacktrace) GROUP BY projectId, stacktraceHash) \
             GROUP BY projectId, stacktraceHash) AS stored USING (projectId, stacktraceHash)",
        );
        rows.append(&others);
        rows.push_sql(&format!(") AS {SAMPLE_TABLE}"));
        Ok(rows)
    }
}
