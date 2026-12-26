//! Whether a test reproduces the problem before the fix (Node's `ReproductionVerification`):
//! the agent is asked to write a test that fails on the code as it is (Red), then to fix the
//! code and to run the same test again (Green). What it does is followed here, by the files
//! it writes and the exit codes of the commands it runs; what it says about it is not taken
//! for a proof.

mod commands;
mod texts;
mod weakening;

pub(super) use texts::SKIPPED_REASON;
pub(crate) use texts::{reproduction_instructions, reproduction_section};

use super::sandbox::CodeAgentWorkspaceGuard;
use chrono::{SecondsFormat, Utc};
use commands::{is_test_file, names_file, repository_path, TestCommand};
use ou_code_host::reproduction::{
    multi_line, single_line, FixReproductionEvidence, FixReproductionStatus, ReproductionPhase,
    TestWeakeningCheck, MAX_COMMAND_LENGTH, MAX_OUTPUT_LENGTH,
};
use std::collections::{BTreeMap, BTreeSet};
use weakening::{check_snapshots, TestSnapshot};

/// The most tests of a change that are followed.
const MAX_TESTS: usize = 20;

/// How far the reproduction is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReproductionPhaseState {
    /// No test has failed on the base code yet.
    Initial,
    /// A test failed on the base code.
    RedConfirmed,
    /// It passes since the code was changed.
    GreenConfirmed,
    /// Nothing is followed: the Runner runs no commands, or the task is none to reproduce.
    Skipped,
}

/// A command that the agent ran.
#[derive(Debug, Clone, Copy)]
pub struct CommandRun<'a> {
    /// The command, as the agent wrote it.
    pub command: &'a str,
    /// Its exit code.
    pub exit_code: Option<i32>,
    /// Whether it was stopped because its time ran out.
    pub timed_out: bool,
    /// What it wrote, without secrets.
    pub output: &'a str,
}

/// A test as it was when it failed on the base code.
#[derive(Debug, Clone)]
struct RedTest {
    /// Where it is now.
    path: String,
    /// Its text then.
    text: Option<String>,
}

/// What an agent's session came to, for the checks after the change is built and tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reproduction {
    /// What is known so far.
    pub evidence: FixReproductionEvidence,
    /// The command that failed on the base code, as the agent wrote it.
    pub(super) command: Option<String>,
    /// Each test's text then, by where the test is now.
    pub(super) red_tests: BTreeMap<String, String>,
}

/// Follows an agent from a failing test to the fix.
#[derive(Debug, Clone)]
pub struct ReproductionStateMachine {
    state: ReproductionPhaseState,
    /// The tests that the agent wrote or changed, in that order.
    tests: Vec<String>,
    /// Whether it changed anything that is no test.
    changed_code: bool,
    /// Whether it did so before a test failed.
    changed_code_before_red: bool,
    /// The tests when one failed.
    red_tests: Vec<RedTest>,
    /// The one of them that the command is for.
    red_test: usize,
    /// The command that failed, as the agent wrote it.
    command: Option<String>,
    red: Option<ReproductionPhase>,
    green: Option<ReproductionPhase>,
}

impl ReproductionStateMachine {
    /// Begins to follow an agent, when `enabled`.
    pub fn new(enabled: bool) -> Self {
        Self {
            state: if enabled {
                ReproductionPhaseState::Initial
            } else {
                ReproductionPhaseState::Skipped
            },
            tests: Vec::new(),
            changed_code: false,
            changed_code_before_red: false,
            red_tests: Vec::new(),
            red_test: 0,
            command: None,
            red: None,
            green: None,
        }
    }

    /// How far it is.
    pub fn phase(&self) -> ReproductionPhaseState {
        self.state
    }

    /// The test that failed on the base code, by where it is now.
    pub fn test_file(&self) -> Option<&str> {
        self.red_tests
            .get(self.red_test)
            .map(|test| test.path.as_str())
    }

    /// Notes that the agent wrote or changed the file at `path`.
    pub fn record_write(&mut self, path: &str) {
        let path = repository_path(path);
        if !is_test_file(&path) {
            self.note_changed_code();
            return;
        }
        self.note_test(&path);
        if self.failed_on_base(&path) {
            self.take_back_green();
        }
    }

    /// Notes that the agent deleted the file at `path`.
    pub fn record_delete(&mut self, path: &str) {
        let path = repository_path(path);
        if !is_test_file(&path) && !self.failed_on_base(&path) {
            self.note_changed_code();
            return;
        }
        self.tests.retain(|test| *test != path);
        if self.failed_on_base(&path) {
            self.take_back_green();
        }
    }

    /// Notes that the agent moved the file at `from` to `to`.
    pub fn record_move(&mut self, from: &str, to: &str) {
        let (from, to) = (repository_path(from), repository_path(to));
        let moved = self.red_tests.iter_mut().find(|test| test.path == from);
        let Some(moved) = moved.filter(|_| is_test_file(&to)) else {
            self.record_delete(&from);
            self.record_write(&to);
            return;
        };
        moved.path.clone_from(&to);
        self.tests.retain(|test| *test != from);
        self.note_test(&to);
        self.take_back_green();
    }

    fn note_test(&mut self, path: &str) {
        if self.tests.len() < MAX_TESTS && !self.tests.iter().any(|test| test == path) {
            self.tests.push(path.to_string());
        }
    }

    fn note_changed_code(&mut self) {
        self.changed_code = true;
        self.changed_code_before_red |= self.state == ReproductionPhaseState::Initial;
        self.take_back_green();
    }

    /// What was Green has to be shown again: the code or the test is another since.
    fn take_back_green(&mut self) {
        if self.state == ReproductionPhaseState::GreenConfirmed {
            self.state = ReproductionPhaseState::RedConfirmed;
            self.green = None;
        }
    }

    fn failed_on_base(&self, path: &str) -> bool {
        self.red_tests.iter().any(|test| test.path == path)
    }

    /// Notes a command that the agent ran in the workspace of `guard`.
    ///
    /// A failure is Red when a test that the agent wrote is what failed, and nothing else was
    /// changed before. Once the code is changed, a run of the same test decides whether it is
    /// Green.
    pub fn record_command(&mut self, guard: &CodeAgentWorkspaceGuard, run: CommandRun<'_>) {
        if self.state == ReproductionPhaseState::Skipped {
            return;
        }
        let red_tests: Vec<String> = self
            .red_tests
            .iter()
            .map(|test| test.path.clone())
            .collect();
        let known: Vec<String> = self.tests.iter().chain(&red_tests).cloned().collect();
        let Some(read) = TestCommand::read(run.command, &known) else {
            return;
        };
        let is_folder = |folder: &str| guard.root().join(folder).is_dir();
        let covers = |tests: &[String]| {
            !tests.is_empty()
                && (self.command.as_deref() == Some(run.command) || read.covers(tests, &is_folder))
        };
        let on_base = !self.changed_code;
        let passed = !run.timed_out && read.passed(run.exit_code);
        let failed = !run.timed_out && read.failed(run.exit_code);
        match self.state {
            ReproductionPhaseState::Initial if on_base => {
                if failed && covers(&self.tests) {
                    self.turn_red(guard, run);
                }
            }
            ReproductionPhaseState::RedConfirmed if on_base => {
                if failed && covers(&self.tests) {
                    self.turn_red(guard, run);
                } else if passed && covers(&red_tests) {
                    // It passes without a fix, so it does not reproduce the problem.
                    self.turn_back_to_initial();
                }
            }
            ReproductionPhaseState::RedConfirmed | ReproductionPhaseState::GreenConfirmed
                if covers(&red_tests) =>
            {
                if passed {
                    self.state = ReproductionPhaseState::GreenConfirmed;
                    self.green = Some(phase(true, run));
                } else if run.timed_out || run.exit_code != Some(0) {
                    self.state = ReproductionPhaseState::RedConfirmed;
                    self.green = Some(phase(false, run));
                }
            }
            _ => {}
        }
    }

    fn turn_red(&mut self, guard: &CodeAgentWorkspaceGuard, run: CommandRun<'_>) {
        self.state = ReproductionPhaseState::RedConfirmed;
        self.command = Some(run.command.to_string());
        self.red_tests = self
            .tests
            .iter()
            .map(|path| RedTest {
                path: path.clone(),
                text: read_test(guard, path),
            })
            .collect();
        self.red_test = self
            .red_tests
            .iter()
            .position(|test| names_file(run.command, &test.path))
            .unwrap_or(self.red_tests.len().saturating_sub(1));
        self.red = Some(ReproductionPhase {
            ran_on_base_code: Some(true),
            ..phase(true, run)
        });
        self.green = None;
    }

    fn turn_back_to_initial(&mut self) {
        self.state = ReproductionPhaseState::Initial;
        self.command = None;
        self.red_tests.clear();
        self.red = None;
        self.green = None;
    }

    /// What is known at the end of the agent's session in the workspace of `guard`. `summary`
    /// is the agent's own; none when nothing was followed.
    pub fn finish(&self, guard: &CodeAgentWorkspaceGuard, summary: &str) -> Option<Reproduction> {
        if self.state == ReproductionPhaseState::Skipped {
            return None;
        }
        let why_not = texts::why_not_reproduced(summary);
        if self.state == ReproductionPhaseState::Initial {
            let reason = why_not.unwrap_or_else(|| {
                if self.changed_code_before_red {
                    "Production code was modified before confirming a failing reproduction test on base code (missing Red phase)."
                } else if self.tests.is_empty() {
                    "No reproduction test was added and confirmed failing on base code before applying the fix."
                } else {
                    "No failing reproduction test run was confirmed on base code (missing Red phase)."
                }
                .to_string()
            });
            return Some(Reproduction {
                evidence: FixReproductionEvidence::without_a_test(
                    FixReproductionStatus::NotReproduced,
                    &reason,
                ),
                command: None,
                red_tests: BTreeMap::new(),
            });
        }
        let red_tests: BTreeMap<String, String> = self
            .red_tests
            .iter()
            .filter_map(|test| Some((test.path.clone(), test.text.clone()?)))
            .collect();
        let mut evidence = FixReproductionEvidence {
            status: FixReproductionStatus::VerifiedRedToGreen,
            test_file: self.test_file().map(ToOwned::to_owned),
            command: self
                .command
                .as_deref()
                .map(|command| single_line(command, MAX_COMMAND_LENGTH)),
            red_phase: self.red.clone(),
            green_phase: self.green.clone(),
            reason: None,
            test_weakening_check: (!red_tests.is_empty()).then(|| check_tests(guard, &red_tests).0),
            base_code_check: None,
        };
        let weakened = evidence
            .test_weakening_check
            .as_ref()
            .filter(|check| !check.passed)
            .and_then(|check| check.summary.clone());
        evidence.reason = if weakened.is_some() {
            weakened
        } else if self.state == ReproductionPhaseState::GreenConfirmed {
            None
        } else if self.green.is_some() {
            Some("Reproduction test failed on base code (Red), but did not pass after applying the fix (Green phase failed).".to_string())
        } else {
            why_not.or_else(|| Some("Reproduction test failed on base code (Red), but was not confirmed passing on the final fix (missing Green phase).".to_string()))
        };
        if evidence.reason.is_some() {
            evidence.status = FixReproductionStatus::NotReproduced;
        }
        Some(Reproduction {
            evidence,
            command: self.command.clone(),
            red_tests,
        })
    }
}

/// A run of the test, `confirmed` when it ended as it had to.
pub(super) fn phase(confirmed: bool, run: CommandRun<'_>) -> ReproductionPhase {
    let output = run.output.trim();
    let start = output
        .char_indices()
        .rev()
        .nth(MAX_OUTPUT_LENGTH.saturating_sub(4))
        .filter(|_| output.chars().count() > MAX_OUTPUT_LENGTH)
        .map(|(start, _)| start);
    // The end of the output is what says how the tests went.
    let output = start.map_or_else(
        || output.to_string(),
        |start| format!("...{}", &output[start..]),
    );
    ReproductionPhase {
        confirmed,
        exit_code: run.exit_code.map(i64::from),
        summary: multi_line(&output, MAX_OUTPUT_LENGTH),
        observed_at: Some(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        ran_on_base_code: None,
    }
}

/// The text of the test at `path`; none when it is gone.
fn read_test(guard: &CodeAgentWorkspaceGuard, path: &str) -> Option<String> {
    let target = guard.resolve_for_read(path).ok()?;
    let bytes = std::fs::read(target.absolute_path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Compares `red_tests` with what is in the workspace now: whether one was weakened, and
/// whether one is another at all.
pub(super) fn check_tests(
    guard: &CodeAgentWorkspaceGuard,
    red_tests: &BTreeMap<String, String>,
) -> (TestWeakeningCheck, bool) {
    let now: Vec<Option<String>> = red_tests
        .keys()
        .map(|path| read_test(guard, path))
        .collect();
    let snapshots: Vec<TestSnapshot<'_>> = red_tests
        .iter()
        .zip(&now)
        .map(|((path, red), now)| TestSnapshot {
            path,
            red,
            now: now.as_deref(),
        })
        .collect();
    let is_another = snapshots.iter().any(|test| test.now != Some(test.red));
    (check_snapshots(&snapshots), is_another)
}

/// The files of a change that are no tests.
pub(super) fn code_files(files: &[String]) -> Vec<String> {
    files
        .iter()
        .map(|file| repository_path(file))
        .filter(|file| !file.is_empty() && !is_test_file(file))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
