//! `console` behaves as `VMRunner`'s: only `log`, messages formatted and capped
//! the same way (1,000 messages, 500,000 characters as the script counts
//! them, 1,000,000 UTF-8 bytes as the host does, 250,000 characters each).

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn console_log_formats_its_arguments_as_vmrunner_does() {
    let result = run("console.log('before throw', { safe: true });
         console.log(1, null, undefined, true, [1, 'two', null]);
         return 'done';")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.log_messages,
        [
            "before throw {\"safe\":true}",
            "1 null undefined true [1,\"two\",null]"
        ]
    );
}

#[tokio::test]
async fn console_has_only_log() {
    for method in ["info", "warn", "error", "debug"] {
        let result = run(&format!("console.{method}('x'); return 'unreachable';")).await;
        assert_eq!(
            result.script_error.as_deref(),
            Some(format!("console.{method} is not a function").as_str())
        );
        assert!(result.log_messages.is_empty());
    }
}

#[tokio::test]
async fn logs_are_capped_by_count_characters_and_bytes() {
    // VMRunnerIsolation.test.ts, "bounds log count and aggregate UTF-8 bytes".
    let count =
        run("for (let i = 0; i < 1100; i++) { console.log('entry-' + i); } return 'done';").await;
    assert_eq!(count.script_error, None);
    assert_eq!(count.log_messages.len(), 1000);
    assert_eq!(
        count.log_messages.last().map(String::as_str),
        Some("entry-999")
    );

    let bytes = run("const message = '\u{e9}'.repeat(70000);
         for (let i = 0; i < 10; i++) { console.log(message); } return 'done';")
    .await;
    assert_eq!(bytes.script_error, None);
    assert_eq!(bytes.log_messages.len(), 7);

    // 200,000 ASCII characters each: the script's 500,000-character budget
    // keeps two, though their 400,000 bytes are far from the host's cap. A
    // short message still fits in what is left.
    let characters = run("const message = 'x'.repeat(200000);
         for (let i = 0; i < 10; i++) { console.log(message); }
         console.log('a short one still fits'); return 'done';")
    .await;
    assert_eq!(characters.script_error, None);
    assert_eq!(characters.log_messages.len(), 3);
    assert_eq!(characters.log_messages[2], "a short one still fits");

    // One message is cut at 250,000 characters (UTF-16 code units, as
    // JavaScript counts them: an emoji is two).
    let long = run(
        "console.log('ab'.repeat(200000)); console.log('\u{1F600}'.repeat(200000)); return 'done';",
    )
    .await;
    assert_eq!(long.script_error, None);
    assert_eq!(long.log_messages.len(), 2);
    assert_eq!(long.log_messages[0].len(), 250_000);
    assert_eq!(long.log_messages[1].chars().count(), 125_000);
    assert_eq!(long.return_value, json!("done"));
}
