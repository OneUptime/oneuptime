//! A detection rule whose YAML nests without end: refused in words, not followed a step of the
//! thread's stack for every level. And the deepest rule, and the deepest record of a log, that are
//! read: that stack has room for them.

use ou_security::log_parsers::log_line_check::check_security_log_lines;
use ou_security::sigma::screen::{screen_row, ScreenVerdict};
use ou_security::sigma::{parse_definition, parse_rule};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// What Rust gives the threads Tokio answers requests on.
const SERVER_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `work` on a thread with a server's stack.
fn on_a_server_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<T> {
    let thread = std::thread::Builder::new().stack_size(SERVER_STACK_BYTES);
    match thread.spawn(work)?.join() {
        Ok(done) => Ok(done),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Why a rule was refused on a server's thread; nothing when it was read.
fn refusal(yaml: String) -> std::io::Result<Option<String>> {
    on_a_server_thread(move || parse_definition(&yaml, None).err())
}

fn rule_with_tags(tags: &str) -> String {
    format!(
        "title: Nested\nid: 11111111-1111-4111-8111-111111111111\ndetection:\n  selection:\n    principalUser: alice\n  condition: selection\ntags:\n  {tags}\n"
    )
}

#[test]
fn lists_in_lists_without_end_are_refused() -> TestResult {
    let refused = refusal(rule_with_tags(&format!("{}x", "- ".repeat(50_000))))?
        .ok_or("the rule was read")?;
    assert!(refused.contains("nested too deeply"), "{refused}");
    Ok(())
}

#[test]
fn a_rule_nested_far_deeper_than_people_write_is_read() -> TestResult {
    let refused = refusal(rule_with_tags(&format!("{}x", "- ".repeat(50))))?;
    assert_eq!(refused, None);
    Ok(())
}

#[test]
fn a_condition_nested_as_deep_as_one_is_read_is_judged() -> TestResult {
    let yaml = format!(
        "title: Nested\ndetection:\n  selection:\n    principalUser: alice\n  condition: {}selection{}\n",
        "not (".repeat(100),
        ")".repeat(100)
    );
    let verdict = on_a_server_thread(move || {
        let rule = parse_rule(&yaml)?;
        Ok::<_, String>(screen_row(
            &rule.clone(),
            &json!({ "principalUser": "alice" }),
        ))
    })??;
    assert_eq!(verdict, ScreenVerdict::Yes);
    Ok(())
}

#[test]
fn a_record_nested_as_deep_as_one_is_read_becomes_its_event() -> TestResult {
    let records = [
        r#"{"eventVersion":"1.09","userIdentity":{"type":"IAMUser","userName":"alice"},"eventTime":"2026-10-19T09:58:00Z","eventSource":"iam.amazonaws.com","eventName":"CreateAccessKey","readOnly":false,"requestParameters":DEEP}"#,
        r#"{"kind":"Event","apiVersion":"audit.k8s.io/v1","level":"Request","auditID":"1","stage":"ResponseComplete","verb":"delete","user":{"username":"alice"},"objectRef":{"resource":"secrets","namespace":"default","name":"a"},"responseStatus":{"code":200},"requestObject":DEEP}"#,
    ];
    for record in records {
        for (open, close) in [("[", "]"), (r#"{"a":"#, "}"), (r#"[{"a":"#, "}]")] {
            // The record itself is a level, and so is what is innermost.
            let around = 510 / open.matches(['[', '{']).count();
            let deep = format!("{}1{}", open.repeat(around), close.repeat(around));
            let line = record.replace("DEEP", &deep);
            let read = on_a_server_thread(move || {
                check_security_log_lines(&line, &Default::default(), Default::default())
            })?;
            assert_eq!(
                (read.lines_read, read.event_count),
                (1, 1),
                "{open} in {record}"
            );
        }
    }
    Ok(())
}
