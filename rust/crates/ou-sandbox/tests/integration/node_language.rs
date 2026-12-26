//! What JavaScript itself does, in 2,670 small scripts: dates, numbers, texts, lists, classes,
//! patterns, what fails and with which words, and what does not parse. Customers wrote their
//! scripts for Node.js, and each answer in the fixtures is what OneUptime's Node.js server gave
//! (#16972). The place in a script that does not parse is counted in the script itself, where
//! Node.js counted lines around it that nobody saw.

use ou_sandbox::{SandboxOptions, SandboxRunner};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIXTURES: [&str; 4] = [
    include_str!("../fixtures/node_language.json"),
    include_str!("../fixtures/node_errors.json"),
    include_str!("../fixtures/node_syntax.json"),
    include_str!("../fixtures/node_searches.json"),
];

/// The scripts that do not answer as Node.js did, one name in a line, and why. The list only gets
/// shorter: none is put on it.
const DIFFERENT: &str = include_str!("../fixtures/node_language_different.txt");

#[derive(Deserialize)]
struct Fixture {
    /// What stands before the scripts that ask for it, such as functions that write any value as
    /// text, and after them.
    helpers: String,
    #[serde(default)]
    after: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    code: String,
    #[serde(rename = "usesHelpers")]
    uses_helpers: bool,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    ret: Value,
    err: Option<String>,
    #[serde(default)]
    logs: Vec<String>,
}

#[tokio::test(flavor = "multi_thread")]
async fn scripts_answer_as_they_did_in_nodejs() -> TestResult {
    let at_once = Arc::new(Semaphore::new(16));
    let mut runs = JoinSet::new();
    for fixture in FIXTURES {
        let Fixture {
            helpers,
            after,
            cases,
        } = serde_json::from_str(fixture)?;
        for case in cases {
            let at_once = Arc::clone(&at_once);
            let code = match case.uses_helpers {
                true => format!("{helpers}{}{after}", case.code),
                false => case.code.clone(),
            };
            runs.spawn(async move {
                let _held = at_once.acquire().await;
                let args = match &case.args {
                    Value::Null => serde_json::json!({}),
                    args => args.clone(),
                };
                let options = SandboxOptions {
                    args: args.into(),
                    script_timeout_ms: 60_000,
                    ..SandboxOptions::default()
                };
                (case, SandboxRunner::new().run_code(&code, options).await)
            });
        }
    }

    let is_name = |line: &&str| !line.is_empty() && !line.starts_with('#');
    let mut known: BTreeSet<&str> = DIFFERENT.lines().filter(is_name).collect();
    let mut wrong = Vec::new();
    while let Some(run) = runs.join_next().await {
        let (case, result) = run?;
        let is_right = result.script_error == case.err
            && result.log_messages == case.logs
            && (case.err.is_some() || result.return_value == case.ret);
        match (is_right, known.remove(case.name.as_str())) {
            (true, false) | (false, true) => {}
            (true, true) => wrong.push(format!("{}: as in Node.js now", case.name)),
            (false, false) => wrong.push(format!(
                "{}: {}\n  Node.js: {} {:?} {:?}\n  here:    {:?} {:?} {:?}",
                case.name,
                case.code,
                case.ret,
                case.err,
                case.logs,
                result.return_value,
                result.script_error,
                result.log_messages
            )),
        }
    }
    wrong.sort();
    assert!(wrong.is_empty(), "{}: {}", wrong.len(), wrong.join("\n"));
    assert!(known.is_empty(), "no scripts have these names: {known:?}");
    Ok(())
}
