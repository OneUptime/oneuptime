//! The largest filter a pipeline or a drop filter may have, read, matched and dropped on a thread
//! with a server's stack: each level of it is a step of that stack, and one that runs out of room
//! ends the process.

use ou_telemetry::pipelines::{compile_filter, evaluate_filter, CompiledFilter, RowFieldLookup};
use ou_testkit::on_a_server_thread;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Row;

impl RowFieldLookup for Row {
    fn get_field(&self, field: &str) -> String {
        field.to_owned()
    }
}

/// Whether the filter matches a row whose every field holds its own name; `None` for what is no
/// filter.
fn matches(filter: String) -> std::io::Result<Option<bool>> {
    on_a_server_thread(move || match compile_filter(&filter, false) {
        CompiledFilter::AlwaysFalse => None,
        filter => Some(evaluate_filter(&Row, &filter)),
    })
}

/// `count` comparisons, all true, joined by `word`.
fn comparisons(count: usize, word: &str) -> String {
    vec!["a = 'a'"; count].join(word)
}

#[test]
fn the_longest_and_deepest_filter_is_matched() -> TestResult {
    for word in [" AND ", " OR "] {
        assert_eq!(matches(comparisons(1_000, word))?, Some(true));
        // Each bracket and each NOT is a level: 128 in all, around comparisons that are one more
        // each.
        let nested = format!(
            "{}{}{}",
            "NOT (".repeat(64),
            comparisons(1_000, word),
            ")".repeat(64)
        );
        assert_eq!(matches(nested)?, Some(true));
    }
    Ok(())
}

#[test]
fn a_filter_past_those_is_none() -> TestResult {
    for filter in [
        comparisons(1_001, " AND "),
        format!("{}a = 'a'{}", "(".repeat(129), ")".repeat(129)),
        format!("{}a = 'a'", "NOT ".repeat(100_000)),
    ] {
        assert_eq!(matches(filter)?, None);
    }
    Ok(())
}
