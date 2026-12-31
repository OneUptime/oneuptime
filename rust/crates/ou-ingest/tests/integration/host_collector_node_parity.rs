//! The host collector's checks and OpAMP answers, against Node's.
//!
//! - `fixtures/node_host_collector_policy.json`: configs and what Node's
//!   `HostCollectorConfigPolicy.check` (js-yaml 4, `CORE_SCHEMA`) found wrong with each, recorded
//!   from every config Node's own policy tests check (at 9d77202ce4e) and a set of YAML edge
//!   cases: keys that are one key once read (number keys JavaScript turns into text, `0x10` and
//!   `16`), list and map keys, tags, anchors and an alias inside its own anchor, documents and
//!   `%YAML`, indentation, characters, and where yaml-rust2 and js-yaml differ (a tab after `:`,
//!   a key longer than 1024 characters, a line starting `: `).
//!   Two of them also hold what Node let pass and this server names: a merge key (`<<`).
//!   A config Node could not read as YAML is matched by that alone: js-yaml and yaml-rust2 word
//!   their reasons differently.

use ou_ingest::host_collector::policy::check_host_collector_config;
use serde::Deserialize;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Debug, Deserialize)]
struct PolicyCase {
    text: String,
    problems: Vec<(String, String)>,
}

const NOT_YAML: &str = "The config is not valid YAML: ";

#[test]
fn every_config_is_judged_as_node_judges_it() -> TestResult {
    let cases: Vec<PolicyCase> =
        serde_json::from_str(include_str!("../fixtures/node_host_collector_policy.json"))?;
    assert!(cases.len() > 370, "{} cases", cases.len());
    judged_as_node_judges(&cases)
}

fn judged_as_node_judges(cases: &[PolicyCase]) -> TestResult {
    let mut mismatches: Vec<String> = Vec::new();
    for case in cases {
        let found: Vec<(String, String)> = check_host_collector_config(&case.text)
            .problems
            .into_iter()
            .map(|problem| (problem.path, problem.message))
            .collect();
        let node_not_yaml = case.problems.len() == 1
            && case.problems[0].0.is_empty()
            && case.problems[0].1.starts_with(NOT_YAML);
        let matches = if node_not_yaml {
            found.len() == 1 && found[0].0.is_empty() && found[0].1.starts_with(NOT_YAML)
        } else {
            found == case.problems
        };
        if !matches {
            let shown: String = case.text.chars().take(300).collect();
            mismatches.push(format!(
                "{shown:?}\n  node: {:?}\n  rust: {found:?}",
                case.problems
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} configs judged differently:\n{}",
        mismatches.len(),
        cases.len(),
        mismatches.join("\n")
    );
    Ok(())
}
