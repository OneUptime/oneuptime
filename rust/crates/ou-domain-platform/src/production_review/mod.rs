//! What a production review reads of the data a pull request touches, beyond production's
//! telemetry: the answers to `ou_ai::production_review::runner::DataReads`.
//!
//! - [`data_changes`]: what the pull request's migrations and dbt models change of a table
//!   (the readers of Node's `ProductionReviewDataImpact`);
//! - [`sensitive_data`]: OneUptime's own rules for the Sensitive data section - what the change
//!   writes to telemetry, does to a store, or adds a column for (Node's
//!   `ProductionReview/SensitiveData`).
//!
//! Each reads text a pull request's author wrote, so each is held to what it may read and takes
//! time in line with it; [`js_regex`] reads Node's own patterns as JavaScript does.

pub mod data_changes;
pub mod data_impact;
pub mod data_reads;
pub mod js_regex;
pub mod leak_review;
pub mod sensitive_data;

/// Whether a reader takes time in line with what it reads, whatever the machine's load and the
/// build: the fastest of three reads of the whole input is at most ten times the fastest of a
/// quarter of it. A reader in line with its input takes four times as long; one that reads it
/// again from each part of it, sixteen.
#[cfg(test)]
pub(crate) fn assert_in_line_with_input<T>(
    name: &str,
    make: &dyn Fn(usize) -> T,
    size: usize,
    read: &dyn Fn(&T),
) {
    use std::time::{Duration, Instant};
    let fastest = |input: &T| {
        (0..3)
            .map(|_| {
                let started = Instant::now();
                read(input);
                started.elapsed()
            })
            .min()
            .unwrap_or_default()
    };
    let quarter = fastest(&make(size / 4));
    let whole = fastest(&make(size));
    assert!(
        whole <= quarter * 10 + Duration::from_millis(250),
        "{name}: {quarter:?} for a quarter, {whole:?} for the whole"
    );
}
