//! What the code agent is told for each kind of code task, and what the commit and the pull
//! request with its change say, through whole runs of tasks (Node's
//! `Tests/TaskHandlers/*.test.ts`).

use super::code_fix_task_tests::{
    bare_repo, edit_divide, git, pending, repository, run_once, Mock, REPO_A,
};
use serde_json::{json, Value};
use std::error::Error;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub(super) type TestResult = Result<(), Box<dyn Error>>;

pub(super) const MODEL: &str = "/api/ai-agent-data/llm-completion";
pub(super) const PULL_REQUEST: &str = "/api/ai-agent-data/open-pull-request";
const FOLDER: &str = "services/cart";
const SUMMARY: &str = "Guarded the divisor.";
const ANALYSIS: &str = "The cart total query runs once per item.";
const CHECKS_ITS_CHANGE: &str = "## Check your change before you finish";

/// What a task left behind: what its model was told, and its pull request and commit.
struct Done {
    prompt: String,
    title: String,
    body: String,
    commit: String,
    pull_request: Value,
    requests: usize,
}

/// A OneUptime with a task of `task_type` that has these `details`, in one repository.
pub(super) fn a_task(
    root: &Path,
    task_type: &str,
    details: Value,
    test_command: Option<&str>,
    replies: &[Value],
) -> Result<(Mock, PathBuf), Box<dyn Error>> {
    let bare = bare_repo(root, "a", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, task_type);
    let mut repository = repository(REPO_A, test_command);
    repository["servicePathInRepository"] = json!(FOLDER);
    let mut details = details;
    details["repositories"] = json!([repository]);
    for path in [
        "/api/ai-agent-data/get-exception-details",
        "/api/ai-agent-data/get-instrumentation-task-details",
    ] {
        mock.answer(path, 200, details.clone());
    }
    mock.llm.lock().extend(replies.iter().cloned());
    Ok((mock, bare))
}

pub(super) fn done(content: &str) -> Value {
    json!({ "content": content, "toolCalls": [] })
}

/// Runs a task whose agent guards the divisor, and reads what came of it.
async fn run(task_type: &str, details: Value) -> Result<Done, Box<dyn Error>> {
    run_with(task_type, details, None, &[edit_divide(), done(SUMMARY)]).await
}

async fn run_with(
    task_type: &str,
    details: Value,
    test_command: Option<&str>,
    replies: &[Value],
) -> Result<Done, Box<dyn Error>> {
    let (root, temp) = (TempDir::new()?, TempDir::new()?);
    let (mock, bare) = a_task(root.path(), task_type, details, test_command, replies)?;
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    let requests = mock.calls_to(MODEL);
    let pull_request = mock
        .calls_to(PULL_REQUEST)
        .pop()
        .ok_or("no pull request was asked for")?;
    let text = |key: &str| pull_request[key].as_str().unwrap_or_default().to_string();
    Ok(Done {
        prompt: requests[0]["messages"][0]["content"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        title: text("title"),
        body: text("body"),
        commit: git(&bare, &["log", "-1", "--format=%B", &text("headBranch")])?,
        requests: requests.len(),
        pull_request,
    })
}

pub(super) fn exception(message: &str) -> Value {
    json!({
        "exception": {
            "id": "exception-1",
            "message": message,
            "stackTrace": "at divide (src/lib.rs:2)",
            "exceptionType": "ArithmeticError",
            "aiClassification": "Expected",
            "service": { "id": "service-1", "name": "cart-api" },
        },
    })
}

fn subject(subject_type: &str) -> Value {
    json!({
        "subjectType": subject_type,
        "subjectTitle": "Checkout latency spike",
        "analysisMarkdown": ANALYSIS,
        "serviceName": "cart-api",
        "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
    })
}

fn infrastructure() -> Value {
    json!({
        "subjectType": "infrastructure",
        "subjectTitle": "Encrypt the buckets of the storage module",
        "analysisMarkdown": "Turn on encryption in the storage module.",
        "infrastructureFix": {
            "groupId": "group-1",
            "checkId": "storage-encrypted-at-rest",
            "checkTitle": "Data is encrypted at rest",
            "title": "Encrypt the buckets of the storage module",
            "cause": "module storage",
            "request": "Turn on encryption in the storage module.",
            "codeKind": "Terraform",
            "paths": ["infra/storage/main.tf"],
            "stores": [
                { "name": "orders|archive", "kind": "Bucket", "region": "eu-west-1", "issueId": "issue-1", "issueUrl": "https://oneuptime.example.com/issues/1" },
                { "name": "invoices", "issueId": "issue-2", "issueUrl": "javascript:alert(1)" },
            ],
            "storeCount": 3,
            "issuesUrl": "https://oneuptime.example.com/issues",
        },
    })
}

fn leaks(has_secrets: bool, strategy: &str) -> Value {
    json!({
        "subjectType": "service",
        "subjectTitle": "Stop cart-api writing card numbers to its logs",
        "analysisMarkdown": "Card numbers are written by charge().",
        "serviceName": "cart-api",
        "telemetryLeakFix": {
            "serviceId": "service-1",
            "serviceName": "cart-api",
            "title": "Stop cart-api writing card numbers to its logs",
            "request": "Card numbers are written by charge().",
            "strategy": strategy,
            "placeCount": 1,
            "leaks": [
                { "signal": "Logs", "dataTypeName": "Card number", "isSecret": false, "location": "attribute", "key": "card.number", "handling": "CallSite" },
                { "signal": "AiCalls", "dataTypeName": "API key", "isSecret": has_secrets, "location": "prompt", "handling": "RedactionStep" },
            ],
            "issues": [
                { "issueId": "issue-1", "title": "Card numbers in logs", "checkId": "telemetry", "signal": "Logs", "issueUrl": "https://oneuptime.example.com/issues/1" },
            ],
            "redactionKeys": ["api.key"],
            "redactionDataTypes": ["ApiKey"],
            "startFiles": ["src/charge.rs"],
            "hasSecrets": has_secrets,
        },
    })
}

/// One kind of task: what its model must be told, and what its commit and pull request say.
struct Kind {
    task_type: &'static str,
    details: Value,
    told: &'static [&'static str],
    title: &'static str,
    commit: &'static str,
    body: &'static [&'static str],
}

fn exception_kinds() -> [Kind; 3] {
    [
        Kind {
            task_type: "FixException",
            details: exception("division by zero"),
            told: &[
                "You are a software engineer fixing a bug in a codebase.",
                "ArithmeticError",
                "at divide (src/lib.rs:2)",
                "NEVER delete or weaken input validation, authentication, authorization,",
                "NEVER change shared utilities or cross-cutting contracts",
            ],
            title: "fix: resolve ArithmeticError in cart-api",
            commit: "This commit fixes an exception detected by OneUptime.",
            body: &[
                "## Exception Fix",
                "**Service:** cart-api",
                "**Type:** ArithmeticError",
                "division by zero",
                "at divide (src/lib.rs:2)",
                "Nothing is merged automatically.",
            ],
        },
        Kind {
            task_type: "WriteRegressionTest",
            details: exception("division by zero"),
            told: &[
                "Write ONLY a failing regression test that reproduces this exception. Do NOT fix the bug.",
                "or weaken the test so it passes",
            ],
            title: "test: reproduce ArithmeticError in cart-api",
            commit: "regression test",
            body: &["## Regression Test", "SHOULD FAIL"],
        },
        Kind {
            task_type: "ImproveExceptionHandling",
            details: exception("division by zero"),
            told: &[
                "HANDLES and REPORTS an error",
                "every input that was accepted before must still be accepted",
                "Do NOT swallow errors",
                "Expected",
            ],
            title: "chore(errors): improve handling of ArithmeticError in cart-api",
            commit: "improves how the code handles",
            body: &[
                "## Error Handling Improvement",
                "expected behavior rather than a code defect",
                "(triage verdict: `Expected`)",
            ],
        },
    ]
}

fn subject_kinds() -> [Kind; 5] {
    [
        Kind {
            task_type: "ImproveInstrumentation",
            details: subject("incident"),
            told: &[
                "improving the observability of a codebase",
                "Never log secrets, credentials, tokens, or full request/response bodies",
                "this change is instrumentation only",
                ANALYSIS,
            ],
            title: "chore(observability): add instrumentation for Checkout latency spike",
            commit: "chore(observability): add instrumentation for Checkout latency spike",
            body: &[
                "## Observability Improvement",
                ANALYSIS,
                "Checkout latency spike",
            ],
        },
        Kind {
            task_type: "ImproveLogging",
            details: subject("service"),
            told: &[
                "improving the LOGGING of a codebase",
                "**Never log secrets or personal data.**",
                "**Fix severity levels.**",
                "**Correlate.**",
                "an error that was visible must stay visible",
                "audit THAT directory's logging",
            ],
            title: "chore(logging): improve logging hygiene for cart-api",
            commit: "chore(logging): improve logging hygiene for cart-api",
            body: &["## Logging Improvement", "cart-api"],
        },
        Kind {
            task_type: "ImproveTracing",
            details: subject("service"),
            told: &[
                "improving the DISTRIBUTED TRACING of a codebase",
                "Span names must be LOW-CARDINALITY",
                "**Propagate context.**",
                "or personal data in span names or attributes",
                "audit THAT directory's tracing",
            ],
            title: "chore(tracing): improve tracing instrumentation for cart-api",
            commit: "chore(tracing): improve tracing instrumentation for cart-api",
            body: &["## Tracing Improvement", "cart-api"],
        },
        Kind {
            task_type: "FixFromIncident",
            details: subject("incident"),
            told: &[
                "fixing the root cause of a production incident",
                "NEVER delete or weaken input validation, authentication, authorization,",
                "Do NOT add unrelated refactors",
                ANALYSIS,
            ],
            title: "fix: Checkout latency spike",
            commit: "fix: Checkout latency spike",
            body: &["## Fix from Incident Analysis", ANALYSIS, "cart-api"],
        },
        Kind {
            task_type: "FixPerformance",
            details: subject("trace"),
            told: &[
                "fixing a measured performance problem in a production trace",
                "Fix ONLY the evidenced pattern(s) above.",
                "**Sequential siblings that could be parallel**",
                "NEVER delete or weaken input validation, authentication, authorization,",
                ANALYSIS,
            ],
            title: "perf: Checkout latency spike",
            commit: "perf: Checkout latency spike",
            body: &[
                "## Performance Fix from Trace Evidence",
                "4bf92f3577b34da6a3ce929d0e0e4736",
                ANALYSIS,
            ],
        },
    ]
}

fn data_security_kinds() -> [Kind; 2] {
    [
        Kind {
            task_type: "FixInfrastructureCode",
            details: infrastructure(),
            told: &[
                "found 3 stores that fail the same check - \"Data is encrypted at rest\"",
                "They are declared in `infra/storage/main.tf` (Terraform): start there.",
                "## The request\n\nTurn on encryption in the storage module.",
                "Do NOT add or edit a resource for each store",
            ],
            title: "fix: Encrypt the buckets of the storage module",
            commit: "Fixes the cause of 3 Data Security issues at once",
            body: &[
                "## Fix the cause of 3 Data Security issues",
                "[Issue](https://oneuptime.example.com/issues/1)",
                "...and 1 more.",
                "[See these issues in OneUptime](https://oneuptime.example.com/issues)",
            ],
        },
        Kind {
            task_type: "FixSensitiveDataInTelemetry",
            details: leaks(false, "CallSites"),
            told: &[
                "stopping a service writing sensitive data to its telemetry",
                "Its records name these files: `src/charge.rs` - start there.",
                "## The request\n\nCard numbers are written by charge().",
                "Never write a real value of the data, or a secret, into the code, a test or your summary",
            ],
            title: "fix: Stop cart-api writing card numbers to its logs",
            commit: "Stops 2 leaks of sensitive data into the service's telemetry",
            body: &[
                "writing sensitive data to its telemetry",
                "| Card number | `card.number` in logs | Fixed where it is written |",
                "| API key | prompt of AI calls | Redaction step |",
                "](https://oneuptime.example.com/issues/1)",
            ],
        },
    ]
}

/// Every kind: its own instructions with the service's folder, its own title, commit and
/// description, the evidence in it.
#[tokio::test]
async fn each_kind_has_its_own_instructions_title_commit_and_description() -> TestResult {
    let kinds = exception_kinds()
        .into_iter()
        .chain(subject_kinds())
        .chain(data_security_kinds());
    let mut played = 0;
    for kind in kinds {
        let name = kind.task_type;
        let done = run(name, kind.details).await?;
        for words in kind.told {
            assert!(
                done.prompt.contains(words),
                "{name}: {words}\n{}",
                done.prompt
            );
        }
        assert!(
            done.prompt.contains(&format!("`{FOLDER}` directory")),
            "{name}: {}",
            done.prompt
        );
        assert_eq!(done.title, kind.title, "{name}");
        assert!(done.commit.contains(kind.commit), "{name}: {}", done.commit);
        assert!(
            done.commit
                .contains("Automatically generated by OneUptime AI Agent."),
            "{name}: {}",
            done.commit
        );
        for words in kind.body.iter().chain(&[SUMMARY]) {
            assert!(done.body.contains(words), "{name}: {words}\n{}", done.body);
        }
        // Only a test that is meant to fail is not to be built, tested and corrected.
        assert_eq!(
            done.prompt.contains(CHECKS_ITS_CHANGE),
            name != "WriteRegressionTest",
            "{name}"
        );
        played += 1;
    }
    assert_eq!(played, 10);
    Ok(())
}

/// A regression test fails until the bug is fixed: the model is asked once, and the pull
/// request says what a red run means.
#[tokio::test]
async fn a_regression_test_that_fails_is_not_sent_back_to_be_corrected() -> TestResult {
    let write_test = json!({
        "content": "",
        "toolCalls": [{
            "id": "c1",
            "name": "write_file",
            "arguments": { "path": "tests/divide.rs", "content": "// divides by zero\n" },
        }],
    });
    let done = run_with(
        "WriteRegressionTest",
        exception("division by zero"),
        Some("exit 1"),
        &[write_test, done("Added a test that divides by zero.")],
    )
    .await?;
    assert_eq!(done.requests, 2, "one session of two turns");
    assert_eq!(
        done.pull_request["runnerVerificationStatus"],
        json!("Skipped")
    );
    assert!(
        done.body
            .contains("EXPECTED to fail until the underlying bug is fixed"),
        "{}",
        done.body
    );
    assert!(!done.body.contains("Repair passes"), "{}", done.body);
    assert_eq!(
        done.pull_request["changedFiles"],
        json!(["tests/divide.rs"])
    );
    Ok(())
}

/// A message can hold what a customer typed: only the pull request's text shows it, never
/// its title or the commit.
#[tokio::test]
async fn an_exceptions_message_is_in_neither_the_title_nor_the_commit() -> TestResult {
    for task_type in [
        "FixException",
        "WriteRegressionTest",
        "ImproveExceptionHandling",
    ] {
        let done = run(task_type, exception("no plan for Example Bakery")).await?;
        for text in [&done.title, &done.commit] {
            assert!(!text.contains("Bakery"), "{task_type}: {text}");
        }
        assert!(done.prompt.contains("Example Bakery"), "{task_type}");
    }
    // Without a type and a service there is still a title.
    let done = run(
        "FixException",
        json!({ "exception": { "id": "e", "message": "Bakery" } }),
    )
    .await?;
    assert_eq!(done.title, "fix: resolve exception");
    Ok(())
}

/// A secret that reached telemetry still works: the pull request asks to rotate it, and the
/// agent is told to say so.
#[tokio::test]
async fn a_leak_of_a_secret_asks_to_rotate_it() -> TestResult {
    let with = run(
        "FixSensitiveDataInTelemetry",
        leaks(true, "CallSitesAndRedactionStep"),
    )
    .await?;
    assert!(
        with.body.contains("> **Rotate the secret.** A secret was written to this service's telemetry. This change stops new copies only"),
        "{}",
        with.body
    );
    assert!(with.body.contains("| API key (secret) |"), "{}", with.body);
    assert!(with
        .prompt
        .contains("Say in your summary that the secret must be rotated."));
    // Both ways of making the fix, then the steps after them.
    for step in [
        "2. For each leak whose \"fix\" is \"CallSite\"",
        "3. For the leaks whose \"fix\" is \"RedactionStep\"",
        "4. Keep what the code does the same",
        "6. If a leak is not written in this repository",
    ] {
        assert!(with.prompt.contains(step), "{step}\n{}", with.prompt);
    }
    let without = run("FixSensitiveDataInTelemetry", leaks(false, "RedactionStep")).await?;
    assert!(!without.body.contains("Rotate"), "{}", without.body);
    assert!(!without.prompt.contains("must be rotated"));
    assert!(without
        .prompt
        .contains("3. Keep what the code does the same"));
    Ok(())
}

/// What a store or an issue is called stays text in its cell, and a link leads to a page.
#[tokio::test]
async fn names_and_addresses_cannot_break_the_table_of_stores() -> TestResult {
    let done = run("FixInfrastructureCode", infrastructure()).await?;
    let rows: Vec<&str> = done
        .body
        .lines()
        .filter(|line| line.starts_with("| ") && !line.starts_with("| ---"))
        .collect();
    assert_eq!(rows.len(), 3, "{}", done.body);
    assert!(
        rows[1].starts_with("| orders\\|archive | Bucket |"),
        "{rows:?}"
    );
    assert!(rows[2].ends_with("| issue\\-2 |"), "{rows:?}");
    assert!(!done.body.contains("javascript:"), "{}", done.body);
    Ok(())
}

/// Everybody with access to the repository reads the title, the commit and the description:
/// for a private record none of them names it, and the agent is told to keep it out of what
/// it writes.
#[tokio::test]
async fn a_private_record_is_named_nowhere_in_the_repository() -> TestResult {
    for (task_type, title) in [
        ("FixFromIncident", "fix: cause found by an AI investigation"),
        (
            "ImproveInstrumentation",
            "chore(observability): add telemetry an AI investigation lacked",
        ),
    ] {
        let mut details = subject("incident");
        details["subjectIsPrivate"] = json!(true);
        let done = run(task_type, details).await?;
        assert_eq!(done.title, title);
        assert!(done.commit.starts_with(title), "{}", done.commit);
        for text in [&done.title, &done.commit, &done.body] {
            assert!(!text.contains("Checkout"), "{task_type}: {text}");
            assert!(!text.contains(ANALYSIS), "{task_type}: {text}");
        }
        assert!(done.body.contains(SUMMARY), "{}", done.body);
        for words in [
            "## This incident is private",
            "do not quote its title or the analysis above",
            "do not name a customer or a person from them",
            "the comments you write in the code",
            "the names you give to tests",
        ] {
            assert!(done.prompt.contains(words), "{task_type}: {words}");
        }
    }
    Ok(())
}
