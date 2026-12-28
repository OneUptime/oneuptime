//! A sample of a profile may be stored without the frames of its call stack, which then has them
//! by itself (#12728). Code that reads the frames of samples, or counts their bytes, has to know
//! that, or takes such a sample for one that had none. All code that does is listed here, with how
//! it goes about it. What each answers is tested where it is.

mod sources;

use sources::{server_files, without_tests};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

/// The tables of samples and of stacks, each with the one that holds its rows on every server.
const TABLES: [&str; 4] = [
    "ProfileSampleItemV3",
    "ProfileSampleItemV3Local",
    "ProfileStackV1",
    "ProfileStackV1Local",
];

const LISTED: [&str; 11] = [
    // Lists and items of the API: has them looked up.
    "ou-analytics-api/src/base_api/handlers.rs",
    // Looks them up.
    "ou-analytics-api/src/pprof.rs",
    // The preview of a Profiles monitor: looks for the stacks of a function.
    "ou-analytics-api/src/profiles_api.rs",
    // The export of a profile: has them looked up.
    "ou-analytics-api/src/telemetry_api/metrics_exceptions_profiles.rs",
    // What the API finds, sorts, groups and adds up by frames: joins them.
    "ou-db-ch/src/query/profile_frames.rs",
    // The check of a Profiles monitor: looks for the stacks of a function.
    "ou-monitor/src/telemetry_monitor/metric_queries.rs",
    // The bill: adds their size.
    "ou-telemetry-jobs/src/telemetry_usage/staging.rs",
    // The rows as sent.
    "ou-telemetry/src/otlp_codec/rows.rs",
    // Stores samples: leaves out the frames of a stack that is stored.
    "ou-telemetry/src/otlp_http/ingest.rs",
    // Everything the Profiler and AI read: looks them up for each stack.
    "ou-telemetry/src/profile_stacks.rs",
    // Knows which stacks are stored.
    "ou-telemetry/src/stored_stacks.rs",
];

/// The server's code, by file, without its tests and its comments.
fn server_code() -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let mut code = BTreeMap::new();
    for (file, path) in server_files()? {
        let source = without_tests(&std::fs::read_to_string(path)?);
        let lines = source.lines();
        let kept: Vec<&str> = lines
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect();
        code.insert(file, kept.join("\n"));
    }
    Ok(code)
}

fn words(code: &str) -> impl Iterator<Item = &str> {
    code.split(|letter: char| !letter.is_alphanumeric() && letter != '_')
}

/// The constants of `code` in whose value one of the tables is named: other code names it by them.
fn constants_of_tables(code: &str) -> Vec<String> {
    let mut found = Vec::new();
    for declared in code.split("const ").skip(1) {
        let Some((name, value)) = declared.split_once(':') else {
            continue;
        };
        // It ends with a semicolon that no bracket holds, as that of `[&str; 2]`.
        let mut open = 0;
        let end = value.find(|letter: char| {
            match letter {
                '(' | '[' | '{' => open += 1,
                ')' | ']' | '}' => open -= 1,
                _ => {}
            }
            letter == ';' && open == 0
        });
        let value = &value[..end.unwrap_or(value.len())];
        // A `const fn` is none.
        let is_constant = words(name).count() == 1;
        if is_constant && words(value).any(|word| TABLES.contains(&word)) {
            found.push(name.to_string());
        }
    }
    found
}

/// Whether `code` names frames: by their column, among all columns, or in the size of a row, by
/// which telemetry is billed.
fn names_frames(code: &str) -> bool {
    let is_one = |word: &str| word == "stacktrace" || word == "byteSize";
    words(code).any(is_one) || code.contains("SELECT *")
}

#[test]
fn all_code_that_reads_frames_of_samples_knows_of_samples_without_them() -> TestResult {
    let two = r#"const OTHER: [&str; 2] = ["LogItemV3", "SpanItemV3"];
        pub const fn name(of: usize) -> &'static str { "ProfileStackV1" }
        pub const BOTH: [&str; 2] = ["LogItemV3", "ProfileStackV1Local"];"#;
    assert_eq!(constants_of_tables(two), ["BOTH"]);

    let code = server_code()?;
    let constants: BTreeSet<String> = code.values().flat_map(|c| constants_of_tables(c)).collect();
    let names_a_table = |word: &str| TABLES.contains(&word) || constants.contains(word);
    let mut found = BTreeSet::new();
    for (file, code) in &code {
        if names_frames(code) && words(code).any(names_a_table) {
            found.insert(file.as_str());
        }
    }
    let listed = BTreeSet::from(LISTED);
    let unlisted: Vec<_> = found.difference(&listed).collect();
    assert!(
        unlisted.is_empty(),
        "The frames of a sample may be in ProfileStackV1 alone. Look them up there, and say in \
         LISTED how it is done: {unlisted:?}"
    );
    let left_over: Vec<_> = listed.difference(&found).collect();
    assert!(left_over.is_empty(), "No longer needed: {left_over:?}");
    Ok(())
}

/// Without it, every sample would go on to have its frames: right, but as large as before.
#[test]
fn every_ingest_hears_which_stacks_clickhouse_took() -> TestResult {
    let builds = |code: &str| {
        code.lines().any(|line| {
            let is_named = ["struct ", "impl ", "->"]
                .iter()
                .any(|word| line.contains(word));
            line.ends_with("OtlpIngestService {") && !is_named
        })
    };
    let mut built_in = Vec::new();
    for (file, code) in server_code()? {
        if builds(&code) {
            assert!(code.contains(".hear_of_stacks_from("), "{file}");
            built_in.push(file);
        }
    }
    let expected = [
        "ou-telemetry/src/production.rs",
        "ou-workers/src/consumers/telemetry.rs",
    ];
    assert_eq!(built_in, expected);
    Ok(())
}
