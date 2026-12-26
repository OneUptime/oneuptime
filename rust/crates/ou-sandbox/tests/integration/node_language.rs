//! What JavaScript itself does, in 1,286 small scripts: dates, numbers, texts, lists, classes,
//! errors. Customers wrote their scripts for Node.js, and each answer in the fixture is what
//! OneUptime's Node.js server gave (#16972).

use ou_sandbox::{SandboxOptions, SandboxRunner};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIXTURE: &str = include_str!("../fixtures/node_language.json");

/// The scripts that do not answer as Node.js did yet, one name in a line. The list only gets
/// shorter: none is put on it.
const STILL_DIFFERENT: &str = include_str!("../fixtures/node_language_different.txt");

#[derive(Deserialize)]
struct Fixture {
    /// The functions that write any value as text, for the scripts that ask for them.
    helpers: String,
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
    let Fixture { helpers, cases } = serde_json::from_str(FIXTURE)?;
    let at_once = Arc::new(Semaphore::new(16));
    let mut runs = JoinSet::new();
    for case in cases {
        let at_once = Arc::clone(&at_once);
        let helpers = if case.uses_helpers { &*helpers } else { "" };
        let code = format!("{helpers}{}", case.code);
        runs.spawn(async move {
            let _held = at_once.acquire().await;
            let args = match &case.args {
                Value::Null => serde_json::json!({}),
                args => args.clone(),
            };
            let options = SandboxOptions {
                args: args.into(),
                ..SandboxOptions::default()
            };
            (case, SandboxRunner::new().run_code(&code, options).await)
        });
    }

    let known: BTreeSet<&str> = STILL_DIFFERENT.lines().collect();
    let (mut newly_wrong, mut still_wrong) = (Vec::new(), BTreeSet::new());
    while let Some(run) = runs.join_next().await {
        let (case, result) = run?;
        let is_right = result.script_error == case.err
            && result.log_messages == case.logs
            && (case.err.is_some() || result.return_value == case.ret);
        if is_right {
            continue;
        }
        if !known.contains(case.name.as_str()) {
            newly_wrong.push(format!(
                "{}: {}\n  Node.js: {} {:?} {:?}\n  here:    {:?} {:?} {:?}",
                case.name,
                case.code,
                case.ret,
                case.err,
                case.logs,
                result.return_value,
                result.script_error,
                result.log_messages
            ));
        }
        still_wrong.insert(case.name);
    }
    newly_wrong.sort();
    assert!(
        newly_wrong.is_empty(),
        "{} scripts do not answer as in Node.js any more:\n{}",
        newly_wrong.len(),
        newly_wrong.join("\n")
    );
    for name in known.iter().filter(|name| !still_wrong.contains(**name)) {
        println!("{name} answers as in Node.js now: take it off node_language_different.txt");
    }
    Ok(())
}
