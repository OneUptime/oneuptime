//! Whether a test reproduced the problem before the fix, through whole runs of tasks: what the
//! pull request says of it, and what OneUptime is told to keep with it (Node's
//! `ReproductionVerification.test.ts` and `VerifyReproductionAgainstBase`).

use super::code_fix_task_tests::{edit_divide, git, run_once};
use super::code_task_recipe_tests::{a_task, done, exception, TestResult, MODEL, PULL_REQUEST};
use serde_json::{json, Value};
use std::error::Error;
use tempfile::TempDir;

const TEST: &str = "tests/divide.test.sh";
const RUN_TEST: &str = "sh tests/divide.test.sh";
/// Fails on the base code, and passes once the divisor is guarded.
const FINDS_THE_GUARD: &str = "grep -q 'b == 0' src/lib.rs\n";

/// A turn in which the model makes these calls.
fn calls(calls: &[(&str, Value)]) -> Value {
    let calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(at, (name, arguments))| {
            json!({ "id": format!("call-{at}"), "name": name, "arguments": arguments })
        })
        .collect();
    json!({ "content": "", "toolCalls": calls })
}

fn writes(path: &str, content: &str) -> (&'static str, Value) {
    ("write_file", json!({ "path": path, "content": content }))
}

fn runs(command: &str) -> (&'static str, Value) {
    ("run_command", json!({ "command": command }))
}

/// The turns of an agent that writes a test, sees it fail, guards the divisor and sees it
/// pass.
fn reproduces() -> Vec<Value> {
    vec![
        calls(&[writes(TEST, FINDS_THE_GUARD), runs(RUN_TEST)]),
        edit_divide(),
        calls(&[runs(RUN_TEST)]),
    ]
}

/// What a fix of an exception came to.
struct Fixed {
    prompt: String,
    pull_request: Value,
    /// What its branch holds: `src/lib.rs`, and the names of all files.
    code: String,
    files: Vec<String>,
}

impl Fixed {
    fn body(&self) -> &str {
        self.pull_request["body"].as_str().unwrap_or_default()
    }

    fn evidence(&self) -> &Value {
        &self.pull_request["reproductionEvidence"]
    }

    #[track_caller]
    fn says(&self, words: &str) {
        assert!(self.body().contains(words), "{words}\n---\n{}", self.body());
    }
}

/// Plays a fix of an exception whose model answers with `replies`, in a repository with this
/// `test_command`.
async fn fixes(
    details: Value,
    test_command: Option<&str>,
    replies: &[Value],
) -> Result<Fixed, Box<dyn Error>> {
    let (root, temp) = (TempDir::new()?, TempDir::new()?);
    let (mock, bare) = a_task(root.path(), "FixException", details, test_command, replies)?;
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    let pull_request = mock
        .calls_to(PULL_REQUEST)
        .pop()
        .ok_or("no pull request was asked for")?;
    let branch = pull_request["headBranch"].as_str().unwrap_or_default();
    Ok(Fixed {
        prompt: mock.calls_to(MODEL)[0]["messages"][0]["content"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        code: git(&bare, &["show", &format!("{branch}:src/lib.rs")])?,
        files: git(&bare, &["ls-tree", "-r", "--name-only", branch])?
            .lines()
            .map(ToOwned::to_owned)
            .collect(),
        pull_request,
    })
}

#[tokio::test]
async fn a_test_that_failed_before_the_fix_is_shown_and_kept_with_the_pull_request() -> TestResult {
    let mut replies = reproduces();
    replies.push(done("Guarded the divisor."));
    let fixed = fixes(exception("division by zero"), None, &replies).await?;
    assert!(
        fixed
            .prompt
            .contains("`Reproduction not possible: <brief reason>`"),
        "{}",
        fixed.prompt
    );
    let evidence = fixed.evidence();
    assert_eq!(evidence["status"], "VerifiedRedToGreen", "{evidence}");
    assert_eq!(evidence["reproductionTestFile"], TEST);
    assert_eq!(evidence["reproductionCommand"], RUN_TEST);
    assert_eq!(evidence["redPhase"]["exitCode"], 1);
    assert_eq!(evidence["greenPhase"]["exitCode"], 0);
    assert_eq!(evidence["testWeakeningCheck"]["passed"], true);
    assert!(evidence.get("baseBranchCheck").is_none(), "{evidence}");
    fixed.says("Reproduction verification (Red \u{2192} Green)");
    fixed.says("- **Reproduction test:** `tests/divide.test.sh`\n- **Command:** `sh tests/divide.test.sh`\n- **Red (before fix):** failed (exit code `1`) on base code\n- **Green (after fix):** passed (exit code `0`)");
    assert_eq!(fixed.files, ["src/lib.rs", TEST]);
    Ok(())
}

#[tokio::test]
async fn a_fix_without_a_test_that_failed_says_so_and_why() -> TestResult {
    let fixed = fixes(
        exception("division by zero"),
        None,
        &[
            edit_divide(),
            done("Guarded the divisor.\nReproduction not possible: it needs a live database"),
        ],
    )
    .await?;
    assert_eq!(fixed.evidence()["status"], "NotReproduced");
    assert_eq!(fixed.evidence()["reason"], "it needs a live database");
    fixed.says("Reproduction verification (Not reproduced)");
    fixed.says("- **Reason:** it needs a live database");
    // What the agent only claims is not taken for a proof.
    let fixed = fixes(
        exception("division by zero"),
        None,
        &[
            edit_divide(),
            done("I wrote a test, saw it fail and saw it pass with the fix."),
        ],
    )
    .await?;
    assert_eq!(fixed.evidence()["status"], "NotReproduced");
    fixed.says(r"- **Reason:** Production code was modified before confirming a failing reproduction test on base code \(missing Red phase\).");
    Ok(())
}

/// The repository's tests want a word that the first fix lacks; the repair adds it.
#[tokio::test]
async fn a_repair_is_tested_with_the_same_test_again() -> TestResult {
    let repair = |to: &str| {
        calls(&[(
            "edit_file",
            json!({
                "path": "src/lib.rs",
                "old_text": "    if b == 0 { 0 } else { a / b }",
                "new_text": to,
            }),
        )])
    };
    let wants = Some("grep -q checked src/lib.rs");
    let mut replies = reproduces();
    replies.push(done("Guarded the divisor."));
    replies.push(repair("    // checked\n    if b == 0 { 0 } else { a / b }"));
    replies.push(done("Added the word."));
    let fixed = fixes(exception("division by zero"), wants, &replies).await?;
    assert_eq!(fixed.pull_request["runnerVerificationStatus"], "Passed");
    assert_eq!(fixed.evidence()["status"], "VerifiedRedToGreen");

    let mut replies = reproduces();
    replies.push(done("Guarded the divisor."));
    replies.push(repair("    a.checked_div(b).unwrap_or(0)"));
    replies.push(done("Used the checked division."));
    let fixed = fixes(exception("division by zero"), wants, &replies).await?;
    assert_eq!(fixed.pull_request["runnerVerificationStatus"], "Passed");
    let evidence = fixed.evidence();
    assert_eq!(evidence["status"], "NotReproduced", "{evidence}");
    assert_eq!(
        evidence["reason"],
        "Reproduction test no longer passed after build verification repair edits."
    );
    assert_eq!(evidence["greenPhase"]["confirmed"], false);
    fixed.says("- **Green (after fix):** failed (exit code `1`)");
    assert!(fixed.code.contains("checked_div"), "{}", fixed.code);
    Ok(())
}

/// A test that is another by the end is run on the code as it was, and the change is put back
/// after it.
#[tokio::test]
async fn a_test_that_was_rewritten_has_to_fail_on_the_code_as_it_was() -> TestResult {
    let fix = |test: &str| {
        let mut replies = vec![
            calls(&[writes(TEST, FINDS_THE_GUARD), runs(RUN_TEST)]),
            edit_divide(),
        ];
        replies.push(calls(&[
            writes("src/guard.rs", "pub const GUARDED: bool = true;\n"),
            writes(TEST, test),
            runs(RUN_TEST),
        ]));
        replies.push(done("Guarded the divisor."));
        replies
    };
    for (test, status, line) in [
        (
            // Neither the edit nor the new file is there on the base code.
            "test -e src/guard.rs || grep -q 'b == 0' src/lib.rs\n",
            "VerifiedRedToGreen",
            "- **Base-code check:** Confirmed \u{2014} final reproduction test fails on unmodified base code (exit code `1`)",
        ),
        (
            "grep -q 'a / b' src/lib.rs\n",
            "NotReproduced",
            "- **Base-code check:** Failed \u{2014} final reproduction test passed on unmodified base code (exit code `0`)",
        ),
    ] {
        let fixed = fixes(exception("division by zero"), None, &fix(test)).await?;
        assert_eq!(fixed.evidence()["status"], status, "{}", fixed.evidence());
        assert_eq!(fixed.evidence()["baseBranchCheck"]["ran"], true);
        fixed.says(line);
        assert!(fixed.code.contains("if b == 0"), "{}", fixed.code);
        assert_eq!(fixed.files, ["src/guard.rs", "src/lib.rs", TEST]);
    }
    Ok(())
}

/// What a test writes can quote a private record, so the pull request leaves it out.
#[tokio::test]
async fn what_the_test_wrote_is_left_out_for_a_private_record() -> TestResult {
    let tells = "grep -q 'b == 0' src/lib.rs || { echo account 4711; exit 1; }\n";
    for is_private in [false, true] {
        let mut details = exception("division by zero");
        details["subjectIsPrivate"] = json!(is_private);
        let fixed = fixes(
            details,
            None,
            &[
                calls(&[writes(TEST, tells), runs(RUN_TEST)]),
                edit_divide(),
                calls(&[runs(RUN_TEST)]),
                done("Guarded the divisor."),
            ],
        )
        .await?;
        assert_eq!(fixed.evidence()["status"], "VerifiedRedToGreen");
        assert_eq!(
            fixed.body().contains("account 4711"),
            !is_private,
            "{}",
            fixed.body()
        );
    }
    Ok(())
}
