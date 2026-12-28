//! The code agent's reproduction of a problem, followed from the files it writes and the
//! commands it runs: a test that fails on the code as it is, and passes with the fix (Node's
//! `ReproductionVerification.test.ts`).

use ou_code_host::reproduction::FixReproductionStatus::{NotReproduced, VerifiedRedToGreen};
use ou_code_host::reproduction::{FixReproductionEvidence, FixReproductionStatus};
use ou_runbook::ReproductionPhaseState::{GreenConfirmed, Initial, RedConfirmed, Skipped};
use ou_runbook::{CodeAgentWorkspaceGuard, CommandRun, ReproductionStateMachine};
use std::error::Error;
use std::fs;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn Error>>;

const TEST: &str = "tests/cart.test.ts";
const RUN_TEST: &str = "npx jest tests/cart.test.ts";
const CODE: &str = "src/cart.ts";
const TEST_TEXT: &str = "test('an empty cart', () => {\n  expect(total([])).toBe(0);\n});\n";

const CODE_FIRST: &str = "Production code was modified before confirming a failing reproduction test on base code (missing Red phase).";
const NO_TEST: &str =
    "No reproduction test was added and confirmed failing on base code before applying the fix.";
const NO_RED: &str =
    "No failing reproduction test run was confirmed on base code (missing Red phase).";
const NO_GREEN: &str = "Reproduction test failed on base code (Red), but was not confirmed passing on the final fix (missing Green phase).";
const GREEN_FAILED: &str = "Reproduction test failed on base code (Red), but did not pass after applying the fix (Green phase failed).";

/// An agent at work in a workspace.
struct Agent {
    _workspace: TempDir,
    guard: CodeAgentWorkspaceGuard,
    followed: ReproductionStateMachine,
}

impl Agent {
    fn new() -> Result<Self, Box<dyn Error>> {
        let workspace = TempDir::new()?;
        Ok(Self {
            guard: CodeAgentWorkspaceGuard::new(workspace.path())?,
            _workspace: workspace,
            followed: ReproductionStateMachine::new(true),
        })
    }

    fn writes(&mut self, path: &str, text: &str) -> TestResult {
        let file = self.guard.root().join(path);
        fs::create_dir_all(file.parent().ok_or("a file has a parent")?)?;
        fs::write(file, text)?;
        self.followed.record_write(path);
        Ok(())
    }

    fn deletes(&mut self, path: &str) -> TestResult {
        fs::remove_file(self.guard.root().join(path))?;
        self.followed.record_delete(path);
        Ok(())
    }

    fn moves(&mut self, from: &str, to: &str) -> TestResult {
        fs::rename(self.guard.root().join(from), self.guard.root().join(to))?;
        self.followed.record_move(from, to);
        Ok(())
    }

    /// Runs `command`, which ends with `exit_code`; none when its time ran out.
    fn runs(&mut self, command: &str, exit_code: impl Into<Option<i32>>) {
        let exit_code = exit_code.into();
        self.followed.record_command(
            &self.guard,
            CommandRun {
                command,
                exit_code,
                timed_out: exit_code.is_none(),
                output: "Tests: 1 of 1 ran",
            },
        );
    }

    /// Writes the test, which fails, and then the fix.
    fn reproduces_and_fixes(&mut self) -> TestResult {
        self.writes(TEST, TEST_TEXT)?;
        self.runs(RUN_TEST, 1);
        assert_eq!(self.followed.phase(), RedConfirmed);
        self.writes(CODE, "export const total = () => 0;\n")
    }

    fn evidence(&self, summary: &str) -> Option<FixReproductionEvidence> {
        self.followed
            .finish(&self.guard, summary)
            .map(|reproduction| reproduction.evidence)
    }

    /// What it comes to, and why when that is nothing.
    fn ends(&self) -> Option<(FixReproductionStatus, Option<String>)> {
        self.evidence("Done.")
            .map(|evidence| (evidence.status, evidence.reason))
    }
}

fn nothing(reason: &str) -> Option<(FixReproductionStatus, Option<String>)> {
    Some((NotReproduced, Some(reason.to_string())))
}

#[test]
fn a_test_that_fails_before_the_fix_and_passes_with_it_is_the_proof() -> TestResult {
    let mut agent = Agent::new()?;
    assert_eq!(agent.followed.phase(), Initial);
    agent.reproduces_and_fixes()?;
    assert_eq!(agent.ends(), nothing(NO_GREEN));
    // The whole suite runs the test as well.
    agent.runs("npm test", 0);
    assert_eq!(agent.followed.phase(), GreenConfirmed);
    let evidence = agent.evidence("Done.").ok_or("nothing was followed")?;
    assert_eq!(evidence.status, VerifiedRedToGreen);
    assert_eq!(evidence.test_file.as_deref(), Some(TEST));
    assert_eq!(evidence.command.as_deref(), Some(RUN_TEST));
    assert_eq!(evidence.reason, None);
    let red = evidence.red_phase.ok_or("no failure")?;
    assert_eq!(
        (red.confirmed, red.exit_code, red.ran_on_base_code),
        (true, Some(1), Some(true))
    );
    assert_eq!(red.summary, "Tests: 1 of 1 ran");
    let green = evidence.green_phase.ok_or("no success")?;
    assert_eq!((green.confirmed, green.exit_code), (true, Some(0)));
    assert!(evidence
        .test_weakening_check
        .is_some_and(|check| check.passed));
    // Nothing is followed where no command runs.
    let followed = ReproductionStateMachine::new(false);
    assert_eq!(followed.phase(), Skipped);
    assert_eq!(followed.finish(&agent.guard, "Done."), None);
    Ok(())
}

#[test]
fn a_failure_after_the_code_was_changed_is_no_proof() -> TestResult {
    let mut agent = Agent::new()?;
    agent.writes(CODE, "export const total = 1;\n")?;
    agent.writes(TEST, TEST_TEXT)?;
    agent.runs(RUN_TEST, 1);
    assert_eq!(agent.followed.phase(), Initial);
    agent.runs(RUN_TEST, 0);
    assert_eq!(agent.ends(), nothing(CODE_FIRST));

    let mut agent = Agent::new()?;
    agent.writes(TEST, TEST_TEXT)?;
    fs::write(agent.guard.root().join("cart.ts"), "")?;
    agent.deletes("cart.ts")?;
    agent.runs(RUN_TEST, 1);
    assert_eq!(agent.ends(), nothing(CODE_FIRST));
    Ok(())
}

#[test]
fn only_a_test_of_the_agent_that_ran_and_failed_is_a_failure() -> TestResult {
    let mut agent = Agent::new()?;
    agent.runs("npm test", 1);
    assert_eq!(agent.ends(), nothing(NO_TEST));
    agent.writes(TEST, TEST_TEXT)?;
    // Not found, not to be run, stopped, passed, no test, another test, another's exit code,
    // and one that may have failed before the test ran.
    agent.runs(RUN_TEST, 127);
    agent.runs(RUN_TEST, 126);
    agent.runs(RUN_TEST, None);
    agent.runs(RUN_TEST, 0);
    agent.runs("npm install --save-dev jest", 1);
    agent.runs("grep -rn jest package.json", 1);
    agent.runs("npx jest tests/orders.test.ts", 1);
    agent.runs("npx jest tests/cart.test.ts | tee out.txt", 1);
    agent.runs("npm ci && npx jest tests/cart.test.ts", 1);
    assert_eq!(agent.followed.phase(), Initial);
    assert_eq!(agent.ends(), nothing(NO_RED));
    // What the agent says of it is the reason then.
    assert_eq!(
        agent
            .evidence("Fixed it.\n\nReproduction not possible: it needs a live database")
            .and_then(|evidence| evidence.reason)
            .as_deref(),
        Some("it needs a live database")
    );
    Ok(())
}

#[test]
fn a_test_that_passes_without_a_fix_begins_anew() -> TestResult {
    let mut agent = Agent::new()?;
    agent.writes(TEST, TEST_TEXT)?;
    agent.runs(RUN_TEST, 1);
    agent.writes(TEST, &TEST_TEXT.replace("toBe(0)", "toBe(1)"))?;
    // Another test that passes says nothing about it.
    agent.runs("npx jest tests/orders.test.ts", 0);
    assert_eq!(agent.followed.phase(), RedConfirmed);
    agent.runs(RUN_TEST, 0);
    assert_eq!(agent.followed.phase(), Initial);
    assert_eq!(agent.followed.test_file(), None);
    // The next test that fails is the one.
    agent.writes("tests/total.test.ts", TEST_TEXT)?;
    agent.runs("npx jest tests/total.test.ts", 1);
    agent.writes("tests/sum.test.ts", TEST_TEXT)?;
    agent.runs("npx jest tests/sum.test.ts", 1);
    assert_eq!(agent.followed.test_file(), Some("tests/sum.test.ts"));
    agent.writes(CODE, "export const total = () => 0;\n")?;
    agent.runs("npx jest tests/sum.test.ts", 0);
    assert_eq!(agent.ends(), Some((VerifiedRedToGreen, None)));
    Ok(())
}

#[test]
fn a_change_after_the_test_passed_has_to_be_tested_again() -> TestResult {
    let mut agent = Agent::new()?;
    agent.reproduces_and_fixes()?;
    for path in [CODE, TEST, "src/deleted.ts"] {
        agent.runs(RUN_TEST, 0);
        assert_eq!(agent.followed.phase(), GreenConfirmed, "{path}");
        if path == "src/deleted.ts" {
            fs::write(agent.guard.root().join(path), "")?;
            agent.deletes(path)?;
        } else {
            let text = fs::read_to_string(agent.guard.root().join(path))?;
            agent.writes(path, &format!("{text}\n"))?;
        }
        assert_eq!(agent.followed.phase(), RedConfirmed, "{path}");
        assert_eq!(agent.ends(), nothing(NO_GREEN), "{path}");
    }
    // A run whose exit code is not the test's confirms nothing, and neither does one of
    // another test.
    agent.runs("npx jest tests/cart.test.ts | tail -20", 0);
    agent.runs("npx jest tests/orders.test.ts", 0);
    agent.runs("sed -n 1,20p tests/cart.test.ts", 0);
    assert_eq!(agent.followed.phase(), RedConfirmed);
    agent.runs(RUN_TEST, 0);
    assert_eq!(agent.ends(), Some((VerifiedRedToGreen, None)));
    // It fails again.
    agent.runs(RUN_TEST, 1);
    assert_eq!(agent.ends(), nothing(GREEN_FAILED));
    agent.runs(RUN_TEST, 0);
    agent.runs(RUN_TEST, None);
    assert_eq!(agent.ends(), nothing(GREEN_FAILED));
    Ok(())
}

#[test]
fn a_test_that_was_weakened_is_no_proof() -> TestResult {
    let mut agent = Agent::new()?;
    agent.reproduces_and_fixes()?;
    agent.writes(TEST, &TEST_TEXT.replace("test(", "test.skip("))?;
    agent.runs(RUN_TEST, 0);
    assert_eq!(agent.followed.phase(), GreenConfirmed);
    assert_eq!(
        agent.ends(),
        nothing("Test weakening detected: tests/cart.test.ts: Added .skip / .todo directive (0 -> 1) between Red and Green.")
    );
    // Gone altogether, and gone to where no test is looked for.
    for gone in [true, false] {
        let mut agent = Agent::new()?;
        agent.reproduces_and_fixes()?;
        agent.runs(RUN_TEST, 0);
        if gone {
            agent.deletes(TEST)?;
        } else {
            agent.moves(TEST, "src/old.txt")?;
        }
        assert_eq!(
            agent.ends(),
            nothing("Test weakening detected: tests/cart.test.ts: Reproduction test file was deleted or emptied between Red and Green.")
        );
    }
    Ok(())
}

#[test]
fn a_test_that_is_moved_is_followed() -> TestResult {
    let mut agent = Agent::new()?;
    agent.reproduces_and_fixes()?;
    agent.runs(RUN_TEST, 0);
    agent.moves(TEST, "tests/total.test.ts")?;
    assert_eq!(agent.followed.phase(), RedConfirmed);
    assert_eq!(agent.followed.test_file(), Some("tests/total.test.ts"));
    agent.runs("npx jest tests/total.test.ts", 0);
    let evidence = agent.evidence("Done.").ok_or("nothing was followed")?;
    assert_eq!(evidence.status, VerifiedRedToGreen);
    assert_eq!(evidence.test_file.as_deref(), Some("tests/total.test.ts"));
    Ok(())
}

#[test]
fn only_the_end_of_a_long_output_is_kept() -> TestResult {
    let mut agent = Agent::new()?;
    agent.writes(TEST, TEST_TEXT)?;
    let output = format!("{}\n1 failed", "x".repeat(5_000));
    agent.followed.record_command(
        &agent.guard,
        CommandRun {
            command: RUN_TEST,
            exit_code: Some(1),
            timed_out: false,
            output: &output,
        },
    );
    let summary = agent
        .evidence("Done.")
        .and_then(|evidence| evidence.red_phase)
        .map(|red| red.summary)
        .unwrap_or_default();
    assert_eq!(summary.chars().count(), 1_000);
    assert!(summary.starts_with("...xxx") && summary.ends_with("x\n1 failed"));
    Ok(())
}
