//! Queries about as long as a request may be, which hold very many parts. Each is read in a time
//! in line with its length: what goes through the rest of the query for each of its parts takes
//! many minutes for them.

use std::time::{Duration, Instant};

use ou_analytics_api::promql_loki::{check_logql, parse_promql};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Far longer than all queries of a test take, on a busy computer too.
const MINUTES: Duration = Duration::from_secs(120);

/// As many of `part` as there is room for in a request, with a comma between two.
fn many(part: &str) -> String {
    vec![part; 1_000_000 / (part.len() + 1)].join(",")
}

#[test]
fn a_query_of_many_parts_is_read_at_once() -> TestResult {
    let started = Instant::now();
    for query in [
        // Each may be grouped, and says so behind its name or behind its brackets.
        format!("f({})", many("sum(1)")),
        format!("f({})", many("sum(1) by (a)")),
        // A time may be `start()` or `end()`.
        format!("f({})", many("a@-1")),
    ] {
        parse_promql(&query)?;
    }
    // Another filter may follow each without a word between them.
    check_logql(&format!(r#"{{app="api"}} | {}"#, many(r#"(a="b")"#)))?;
    let took = started.elapsed();
    assert!(took < MINUTES, "{took:?}");
    Ok(())
}
