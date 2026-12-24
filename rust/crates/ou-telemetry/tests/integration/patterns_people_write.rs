//! A pattern a project's people write runs as the JavaScript regular expression it is.
//!
//! A scrub rule, a metric rule and a grouping pattern each hold a regular expression as
//! JavaScript reads it. The `regex`, `regex-automata` and `fancy-regex` crates read the same text
//! another way: a rule that hid a phone number between Japanese letters hid nothing (#17133, and
//! #14993 and #15168 before it). Such a pattern is compiled with
//! `ou_model_hooks::linear_pattern::linear_regexp`.
//!
//! This reads the production code of every crate for an expression built from a text that is not
//! written right there. Each file that builds one is listed below, with how many it builds and
//! from what. A new one fails here until it is compiled with `linear_regexp`, or listed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// How an expression of those crates is made.
const CALLS: [&str; 5] = [
    "Regex::new(",
    "RegexBuilder::new(",
    "RegexSet::new(",
    "RegexSetBuilder::new(",
    "Regex::new_many(",
];

/// How their builders make one.
const BUILDER_CALLS: [&str; 3] = [".build(", ".build_many(", ".build_from_hir("];

/// Each file that builds an expression from a text not written right there: how many, and from
/// what.
const LISTED: &[(&str, usize, &str)] = &[
    (
        "ee/Rust/ou-ee/src/admin_query_console.rs",
        1,
        "the statements the file blocks",
    ),
    (
        "rust/crates/ou-admin/src/support_bundle_probes.rs",
        11,
        "patterns the file writes from parts of its own",
    ),
    (
        "rust/crates/ou-agent/src/k8s_logs.rs",
        1,
        "a namespace's name in the agent's settings, escaped but for its stars",
    ),
    (
        "rust/crates/ou-agent/src/redact.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-agent/src/severity.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai-eval/src/data_security/scoring.rs",
        2,
        "what the eval's own cases expect in a fix",
    ),
    (
        "rust/crates/ou-ai/src/agentic/schema.rs",
        1,
        "the schema of a connected server's tool, not on linear_regexp yet",
    ),
    (
        "rust/crates/ou-ai/src/auto_remediation/command_policy.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/closed_loop/autonomy_cache.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/code_fix/lessons/brief.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/code_fix/lessons/extractor.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/code_fix/lessons/model.rs",
        3,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/llm_connections/error.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/meaning.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/postmortem_memory.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/run_attempts.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-ai/src/toolbox/data_obs_and_rules.rs",
        2,
        "the patterns of a rule Ask AI saves, not on linear_regexp yet",
    ),
    (
        "rust/crates/ou-ai/src/toolbox/data_security_writes.rs",
        1,
        "the patterns of a rule Ask AI saves, not on linear_regexp yet",
    ),
    (
        "rust/crates/ou-analytics-api/src/promql_loki/label_matchers.rs",
        1,
        "a query's label matcher, which Prometheus reads as RE2",
    ),
    (
        "rust/crates/ou-command-redaction/src/js.rs",
        1,
        "the crate's own patterns, written for JavaScript and translated",
    ),
    (
        "rust/crates/ou-databases/src/container_command.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-domain-core/src/infra_hooks/android_redactor.rs",
        1,
        "a pattern the file writes from parts of its own",
    ),
    (
        "rust/crates/ou-domain-core/src/monitors_probes/service_and_k8s_queries.rs",
        1,
        "a query's label matcher, which Prometheus reads as RE2",
    ),
    (
        "rust/crates/ou-domain-core/src/network_manufacturer.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-domain-incidents/src/postmortem_note_action_items.rs",
        8,
        "patterns the file writes from parts of its own",
    ),
    (
        "rust/crates/ou-domain-platform/src/data_observability/bi/tables.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-domain-platform/src/data_security/actions/rules.rs",
        2,
        "the patterns of a rule an AI drafts, not on linear_regexp yet",
    ),
    (
        "rust/crates/ou-domain-platform/src/data_security/ai/group_names.rs",
        1,
        "a data store's name, escaped",
    ),
    (
        "rust/crates/ou-domain-platform/src/data_security/telemetry/leak_template.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-frontend-host/src/docs/search_words.rs",
        3,
        "the word rules of the documentation's languages",
    ),
    (
        "rust/crates/ou-frontend-host/src/docs/translations.rs",
        3,
        "patterns the file writes from parts of its own",
    ),
    (
        "rust/crates/ou-home/src/templates.rs",
        1,
        "a pattern of the website's own templates",
    ),
    (
        "rust/crates/ou-log-redaction/src/text.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-network-events/src/syslog/vendor.rs",
        2,
        "the patterns of the syslog catalog",
    ),
    (
        "rust/crates/ou-ops/src/doctor/logs_and_bundle.rs",
        11,
        "patterns the file writes from parts of its own",
    ),
    (
        "rust/crates/ou-runbook/src/code_agent_tools.rs",
        2,
        "what the code agent searches a repository for, in the words its tool documents",
    ),
    (
        "rust/crates/ou-runbook/src/governance.rs",
        3,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-sandbox/src/js/regexp.rs",
        2,
        "a JavaScript regular expression, translated: what linear_regexp runs",
    ),
    (
        "rust/crates/ou-sandbox/src/js/regexp_linear.rs",
        1,
        "a JavaScript regular expression without its look-arounds",
    ),
    (
        "rust/crates/ou-security/src/connector_normalizers/crowdsec_scenarios.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-security/src/connector_normalizers/neuvector.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-setup/src/lib.rs",
        1,
        "the crate's own patterns",
    ),
    (
        "rust/crates/ou-telemetry/src/exception/mod.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-telemetry/src/pipelines/log_trace_pipelines.rs",
        1,
        "a Grok pattern, its macros written out",
    ),
    (
        "rust/crates/ou-telemetry/src/pipelines/mod.rs",
        1,
        "a LIKE filter's text, escaped but for its % and _",
    ),
    (
        "rust/crates/ou-telemetry/src/pipelines/scrub_rules.rs",
        1,
        "the names a Sensitive Attribute Keys rule hides, a constant",
    ),
    (
        "rust/crates/ou-telemetry/src/scrub_built_in_patterns.rs",
        2,
        "the built-in scrub patterns",
    ),
    (
        "rust/crates/ou-telemetry/src/stack_trace_parser.rs",
        1,
        "the file's own patterns",
    ),
    (
        "rust/crates/ou-telemetry/src/validation.rs",
        1,
        "a metric rule's pattern, checked before it is saved",
    ),
    (
        "rust/crates/ou-workflow/src/transform.rs",
        1,
        "the pattern of a workflow's Transform Data step, not on linear_regexp yet",
    ),
];

#[test]
fn a_pattern_people_write_is_compiled_as_the_javascript_it_is() -> TestResult {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut built: BTreeMap<String, usize> = BTreeMap::new();
    let mut read = 0;
    for folder in ["rust/crates", "ee/Rust"] {
        // The Enterprise Edition's folder is not in every checkout.
        let root = repository.join(folder);
        if !root.is_dir() {
            continue;
        }
        for path in production_files(&root)? {
            let source = std::fs::read_to_string(&path)?;
            read += 1;
            let count = built_from_elsewhere(&source);
            if count > 0 {
                let name = path.strip_prefix(&repository)?.to_string_lossy();
                built.insert(name.replace('\\', "/"), count);
            }
        }
    }
    assert!(
        read > 1_000,
        "only {read} files of the crates' sources were read"
    );

    let is_enterprise_here = repository.join("ee/Rust").is_dir();
    let listed: BTreeMap<String, usize> = LISTED
        .iter()
        .filter(|(file, ..)| is_enterprise_here || !file.starts_with("ee/"))
        .map(|(file, count, _)| ((*file).to_string(), *count))
        .collect();
    let unlisted: Vec<String> = built
        .iter()
        .filter(|(file, count)| listed.get(*file) != Some(*count))
        .map(|(file, count)| format!("{file} builds {count}"))
        .collect();
    assert_eq!(
        unlisted,
        Vec::<String>::new(),
        "an expression built from a text that is not written right there: compile what people \
         write with `linear_regexp`, or list the file here with what it builds from"
    );
    let gone: Vec<&String> = listed
        .keys()
        .filter(|file| !built.contains_key(*file))
        .collect();
    assert_eq!(
        gone,
        Vec::<&String>::new(),
        "listed, and builds none any more"
    );
    Ok(())
}

#[test]
fn an_expression_built_from_elsewhere_is_told_from_one_written_in_place() {
    for (source, count) in [
        ("let regex = Regex::new(&rule.pattern);", 1),
        ("fancy_regex::RegexBuilder::new(\n    pattern,\n)", 1),
        ("use regex_automata::meta::Regex;\nRegex::builder().build(pattern)", 1),
        ("Regex::new(&format!(\"^{name}$\"))", 1),
        ("Regex::new(r\"\\d+\"); Regex::new(\n    r#\"\"a\"\"#,\n)", 0),
        ("Regex::new(concat!(\"a\", \"b\"))", 0),
        ("Regex::new(EMAIL_ADDRESS); Regex::new(&crate::words::SPACE)", 0),
        ("use regex_automata::Input;\nlet cache = Cache::builder().build();", 0),
        ("// Regex::new(pattern)\n/// `Regex::new(pattern)`", 0),
        ("JsRegex::new(pattern)", 0),
        (
            "#[cfg(test)]\nmod tests;\nRegex::new(pattern);\n#[cfg(test)]\nmod more {\n    Regex::new(pattern);\n}",
            1,
        ),
    ] {
        assert_eq!(built_from_elsewhere(source), count, "{source}");
    }
}

/// The files of the crates below `root` that are built into a server, an agent or a tool.
fn production_files(root: &Path) -> TestResult<Vec<PathBuf>> {
    let mut folders = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if path.is_dir() {
                if !["target", "tests", "benches", "examples"].contains(&name.as_str()) {
                    folders.push(path);
                }
                continue;
            }
            let is_test = ["tests.rs", "testing.rs", "test_support.rs"].contains(&name.as_str())
                || name.ends_with("_tests.rs");
            let is_source = path.components().any(|part| part.as_os_str() == "src");
            if name.ends_with(".rs") && is_source && !is_test {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// How many expressions `source` builds from a text that is not written right there.
fn built_from_elsewhere(source: &str) -> usize {
    let tests = source
        .match_indices("#[cfg(test)]\nmod ")
        .map(|(at, _)| at)
        .find(|at| {
            let module = source[*at..].lines().nth(1).unwrap_or_default();
            module.ends_with('{')
        });
    let production = &source[..tests.unwrap_or(source.len())];
    let code: String = production
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| [line, "\n"])
        .collect();
    let reads_builders = code.contains("regex_automata") || code.contains("fancy_regex");
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let made = CALLS.iter().flat_map(|call| {
        code.match_indices(call)
            .filter(|(at, _)| !code[..*at].ends_with(is_name))
            .map(|(at, _)| at + call.len())
    });
    let built = BUILDER_CALLS
        .iter()
        .filter(|_| reads_builders)
        .flat_map(|call| code.match_indices(call).map(|(at, _)| at + call.len()));
    made.chain(built)
        .filter(|at| !is_written_in_place(&code[*at..]))
        .count()
}

/// Whether what a call is given - `given`, up to the end of the file - is written right there: a
/// literal or a constant, or nothing.
fn is_written_in_place(given: &str) -> bool {
    let given = given.trim_start().trim_start_matches('&');
    if ["\"", "r\"", "r#", "concat!(", ")"]
        .iter()
        .any(|start| given.starts_with(start))
    {
        return true;
    }
    let path = given
        .split([')', ',', '\n'])
        .next()
        .unwrap_or_default()
        .trim();
    let name = path.rsplit("::").next().unwrap_or_default();
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}
