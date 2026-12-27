//! What the runs of a data pipeline tell the workflows that wait for the pipeline
//! ([`crate::FoundOut`]), wherever OneUptime reads them from: OpenLineage, dbt or traces.

use crate::service::found_out::FoundRow;
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// What a run writes on its pipeline. The state is the first of them.
const RUN_COLUMNS: &[&str] = &[
    "lastRunState",
    "runCount",
    "expectedRunIntervalInSeconds",
    "lateAt",
    "typicalRunDurationInSeconds",
    "lastRunId",
    "lastRunStartedAt",
    "lastRunEndedAt",
    "lastRunDurationInSeconds",
    "lastSuccessAt",
    "lastFailureAt",
    "lastErrorMessage",
];

/// Whether the last run that ended failed. A pipeline none of whose runs ended has not failed.
pub fn has_failed_last(
    last_success_at: Option<DateTime<Utc>>,
    last_failure_at: Option<DateTime<Utc>>,
) -> bool {
    // None is before any time.
    last_failure_at > last_success_at
}

/// The pipeline `id` of `project_id`, for a write of one of its runs. Every run takes its state
/// from running to complete and moves the rest on. There is news when the run `ends_otherwise`
/// than the one that ended before it, and when it lifts the circuit breaker's stop.
pub fn run_of_pipeline(project_id: Uuid, id: Uuid, ends_otherwise: bool) -> FoundRow {
    let row = FoundRow {
        table_name: "DataPipeline",
        id,
        project_id,
        news: &["circuitBreakerStoppedAt"],
        moves_with_every_pass: RUN_COLUMNS,
    };
    if !ends_otherwise {
        return row;
    }
    FoundRow {
        news: &["circuitBreakerStoppedAt", "lastRunState"],
        moves_with_every_pass: &RUN_COLUMNS[1..],
        ..row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pipeline_has_failed_last_when_no_run_succeeded_since() {
        let [earlier, later] = [1, 2].map(|at| DateTime::from_timestamp(at, 0));
        for (succeeded, failed, has_failed) in [
            (None, None, false),
            (earlier, None, false),
            (None, earlier, true),
            (earlier, later, true),
            (later, earlier, false),
        ] {
            assert_eq!(
                has_failed_last(succeeded, failed),
                has_failed,
                "{succeeded:?} {failed:?}"
            );
        }
    }

    /// Each column is told as one of the two, or it would be read twice.
    #[test]
    fn the_state_of_a_run_is_news_only_when_it_ends_otherwise() {
        for ends_otherwise in [true, false] {
            let row = run_of_pipeline(Uuid::nil(), Uuid::nil(), ends_otherwise);
            assert_eq!(row.news.contains(&"lastRunState"), ends_otherwise);
            assert_eq!(
                row.moves_with_every_pass.contains(&"lastRunState"),
                !ends_otherwise
            );
            assert_eq!(row.news.len() + row.moves_with_every_pass.len(), 13);
        }
    }
}
