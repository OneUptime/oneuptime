//! What the agent is asked for a fix that can be reproduced, and what the pull request says
//! of whether it was.

use crate::code_agent::CodeFixTaskType;
use ou_code_host::reproduction::{
    single_line, FixReproductionEvidence, FixReproductionStatus, ReproductionPhase,
    TestWeakeningCheck, MAX_REASON_LENGTH,
};
use ou_markdown::escape::{escape_markdown_inline, markdown_code_span};
use regex_automata::meta::Regex;
use std::sync::LazyLock;

/// Why nothing was reproduced where the Runner runs no commands.
pub(crate) const SKIPPED_REASON: &str = "Command execution is unavailable on this Runner (un-sandboxed global Runner). Red-to-Green reproduction verification was skipped; your repository's CI checks the pull request.";

/// The most findings of a weakened test that a pull request lists.
const MAX_LISTED_FINDINGS: usize = 5;

/// The line in which the agent says why it could not reproduce the problem.
static NOT_POSSIBLE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?im)^[\s*_`-]*reproduction\s+not\s+possible[\s*_`]*:[\s*_`]*(.+)$").ok()
});

/// What `summary`, the agent's own, says of why the problem could not be reproduced.
pub(super) fn why_not_reproduced(summary: &str) -> Option<String> {
    let regex = NOT_POSSIBLE.as_ref()?;
    let mut captures = regex.create_captures();
    regex.captures(summary, &mut captures);
    let reason = &summary[captures.get_group(1)?.range()];
    let reason = single_line(
        reason
            .trim_end_matches(|mark: char| mark.is_whitespace() || matches!(mark, '*' | '_' | '`')),
        MAX_REASON_LENGTH,
    );
    (!reason.is_empty()).then_some(reason)
}

/// How a fix of `task_type` is to show that it fixes the problem, for an agent that can run
/// commands. `is_private` when the task comes from a private record.
pub(crate) fn reproduction_instructions(task_type: CodeFixTaskType, is_private: bool) -> String {
    let captured = match task_type {
        CodeFixTaskType::FixException => "the production exception (matching the failing condition, inputs, or edge case from the stack trace)",
        CodeFixTaskType::FixPerformance => "the measured performance defect (for example, asserting bounded query/call counts instead of an N+1 loop, or confirming independent operations execute concurrently rather than sequentially)",
        _ => "the defective behavior identified by the analysis above",
    };
    let private = if is_private {
        "\n- Do NOT include confidential record titles, customer names, or investigation prose in test names or comments."
    } else {
        ""
    };
    format!(
        "## Reproduce before fixing (Red \u{2192} Green)

You have `run_command` available on this Runner. Follow a strict Red-to-Green workflow instead of editing production code blindly:

1. **Reproduce (Red):** Before editing any production source file, add a minimal, focused test (following this repository's existing test conventions and framework) that captures {captured}. Run that test with `run_command` and confirm it **fails (non-zero exit code)** against the unmodified base code.
2. **Fix:** Implement the minimal production fix for the root cause.
3. **Verify (Green):** Re-run the exact same reproduction test (plus the relevant existing test suite) with `run_command` and confirm it **passes (exit code 0)**.

Rules for reproduction verification:
- Do NOT edit production source files until your reproduction test has failed on the base code.
- Run the reproduction test as a command of its own, without a pipe, `;` or `||` after it: the Runner reads the command's exit code, which has to be the test's.
- NEVER weaken, skip (`.skip`, `xit`, `xtest`, `@pytest.mark.skip`, `t.Skip`, etc.), empty, or delete your reproduction test to make it pass \u{2014} the Runner checks the test diff between Red and Green automatically.
- Keep the reproduction test fast, deterministic, and free of external network calls.{private}
- If the issue genuinely cannot be reproduced locally in this environment (for example, it requires external infrastructure, live credentials, or a production-only race), state why on a single line starting with `Reproduction not possible: <brief reason>` in your final summary and still apply the best minimal fix you can."
    )
}

fn exit_code(code: Option<i64>) -> String {
    code.map_or_else(
        || "no exit code".to_string(),
        |code| format!("exit code `{code}`"),
    )
}

/// `output` in a fold with `title`, or nothing when it is empty.
fn folded(title: &str, output: &str) -> String {
    if output.trim().is_empty() {
        return String::new();
    }
    let output = output.replace("</details", "<\\/details");
    let longest = output
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!(
        "\n\n<details><summary>{title}</summary>\n\n{fence}text\n{output}\n{fence}\n\n</details>"
    )
}

/// What the check of the test itself says.
fn weakening_line(check: &TestWeakeningCheck) -> String {
    if check.passed {
        return "- **Test-weakening check:** Passed (no assertions removed, no skip directives added, reproduction test intact)".to_string();
    }
    let listed: Vec<String> = check
        .findings
        .iter()
        .take(MAX_LISTED_FINDINGS)
        .map(|finding| {
            let file = if finding.file_path.is_empty() {
                String::new()
            } else {
                format!("{}: ", escape_markdown_inline(&finding.file_path))
            };
            format!("{file}{}", escape_markdown_inline(&finding.detail))
        })
        .collect();
    let details = if listed.is_empty() {
        escape_markdown_inline(
            check
                .summary
                .as_deref()
                .unwrap_or("reproduction test was weakened between Red and Green"),
        )
    } else {
        listed.join("; ")
    };
    format!("- **Test-weakening check:** Failed \u{2014} {details}")
}

/// The test, its command, its two runs and the checks of them, each on a line.
fn evidence_lines(evidence: &FixReproductionEvidence) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(file) = &evidence.test_file {
        lines.push(format!(
            "- **Reproduction test:** {}",
            markdown_code_span(file)
        ));
    }
    if let Some(command) = &evidence.command {
        lines.push(format!("- **Command:** {}", markdown_code_span(command)));
    }
    if let Some(red) = &evidence.red_phase {
        let code = exit_code(red.exit_code);
        lines.push(if red.confirmed {
            let on_base = if red.ran_on_base_code == Some(true) {
                " on base code"
            } else {
                ""
            };
            format!("- **Red (before fix):** failed ({code}){on_base}")
        } else {
            format!("- **Red (before fix):** not confirmed ({code})")
        });
    }
    if let Some(green) = &evidence.green_phase {
        let code = exit_code(green.exit_code);
        let word = if green.confirmed { "passed" } else { "failed" };
        lines.push(format!("- **Green (after fix):** {word} ({code})"));
    }
    if let Some(check) = &evidence.test_weakening_check {
        lines.push(weakening_line(check));
    }
    if let Some(check) = evidence.base_code_check.as_ref().filter(|check| check.ran) {
        let code = exit_code(check.exit_code);
        lines.push(if check.failed_on_base {
            format!("- **Base-code check:** Confirmed \u{2014} final reproduction test fails on unmodified base code ({code})")
        } else {
            format!("- **Base-code check:** Failed \u{2014} final reproduction test passed on unmodified base code ({code})")
        });
    }
    lines
}

/// What the pull request says of `evidence` (`renderFixReproductionPullRequestSection`).
/// `is_private` when it comes from a private record: what the test wrote is left out then.
pub(crate) fn reproduction_section(evidence: &FixReproductionEvidence, is_private: bool) -> String {
    let status = evidence.status.as_str();
    let reason =
        |default: &str| escape_markdown_inline(evidence.reason.as_deref().unwrap_or(default));
    let output = |phase: &Option<ReproductionPhase>, confirmed: bool| {
        phase
            .as_ref()
            .filter(|phase| !is_private && phase.confirmed == confirmed)
            .map(|phase| phase.summary.clone())
            .unwrap_or_default()
    };
    match evidence.status {
        FixReproductionStatus::Skipped => format!(
            "\n\n## \u{2139}\u{fe0f} Reproduction verification (Skipped)\n\n- **Status:** `{status}`\n- **Reason:** {}",
            reason(SKIPPED_REASON)
        ),
        FixReproductionStatus::VerifiedRedToGreen => format!(
            "\n\n## \u{2705} Reproduction verification (Red \u{2192} Green)\n\nA minimal reproduction test failed against base code (**Red**) and passed after applying the fix (**Green**).\n\n- **Status:** `{status}`\n{}{}",
            evidence_lines(evidence).join("\n"),
            folded(
                "Reproduction failure output (Red)",
                &output(&evidence.red_phase, true)
            )
        ),
        FixReproductionStatus::NotReproduced => {
            let mut lines = vec![
                format!("- **Status:** `{status}`"),
                format!(
                    "- **Reason:** {}",
                    reason("A failing reproduction test could not be verified on base code before applying the fix.")
                ),
            ];
            lines.extend(evidence_lines(evidence));
            format!(
                "\n\n## \u{26a0}\u{fe0f} Reproduction verification (Not reproduced)\n\nA Red-to-Green reproduction cycle could not be verified before opening this pull request. Review the diff carefully before merging.\n\n{}{}",
                lines.join("\n"),
                folded(
                    "Post-fix reproduction output (Green failed)",
                    &output(&evidence.green_phase, false)
                )
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_code_host::reproduction::{TestWeakeningFinding, TestWeakeningKind};

    #[test]
    fn the_agent_says_on_a_line_why_it_could_not_reproduce_the_problem() {
        for (summary, reason) in [
            (
                "Applied null guard.\n\nReproduction not possible: requires live Stripe webhook signature.",
                Some("requires live Stripe webhook signature."),
            ),
            (
                "- **Reproduction not possible:** Missing local Postgres cluster\n\nDone.",
                Some("Missing local Postgres cluster"),
            ),
            (
                "`Reproduction not possible: it is a race`",
                Some("it is a race"),
            ),
            ("Fixed the bug and ran tests.", None),
            ("", None),
        ] {
            assert_eq!(why_not_reproduced(summary).as_deref(), reason, "{summary}");
        }
    }

    #[test]
    fn each_kind_of_fix_is_asked_for_a_test_of_its_own_problem() {
        for (task_type, captures) in [
            (
                CodeFixTaskType::FixException,
                "edge case from the stack trace",
            ),
            (CodeFixTaskType::FixPerformance, "bounded query/call counts"),
            (
                CodeFixTaskType::FixFromIncident,
                "identified by the analysis above",
            ),
        ] {
            let instructions = reproduction_instructions(task_type, false);
            assert!(instructions.contains(captures), "{instructions}");
            assert!(instructions.contains("Do NOT edit production source files until your reproduction test has failed on the base code."));
            assert!(instructions.contains("NEVER weaken, skip"));
            assert!(!instructions.contains("customer names"));
        }
        assert!(
            reproduction_instructions(CodeFixTaskType::FixFromIncident, true).contains(
                "Do NOT include confidential record titles, customer names, or investigation prose in test names or comments."
            )
        );
    }

    #[test]
    fn what_the_test_wrote_ends_neither_its_fold_nor_its_fence() {
        let folded = folded("Output", "```\n</details>\n````");
        assert_eq!(
            folded,
            "\n\n<details><summary>Output</summary>\n\n`````text\n```\n<\\/details>\n````\n`````\n\n</details>"
        );
        assert_eq!(super::folded("Output", " \n"), "");
    }

    #[test]
    fn weakening_line_reports_pass_findings_summary_and_default_failure() {
        let passed = TestWeakeningCheck {
            passed: true,
            findings: vec![],
            summary: None,
        };
        assert!(weakening_line(&passed).contains("Passed"));

        let with_findings = TestWeakeningCheck {
            passed: false,
            findings: vec![
                TestWeakeningFinding {
                    kind: TestWeakeningKind::AssertionsReduced,
                    file_path: "tests/a.rs".into(),
                    detail: "removed `assert_eq!`".into(),
                },
                TestWeakeningFinding {
                    kind: TestWeakeningKind::SkipDirectiveAdded,
                    file_path: String::new(),
                    detail: "added #[ignore]".into(),
                },
            ],
            summary: Some("ignored when findings exist".into()),
        };
        let line = weakening_line(&with_findings);
        assert!(line.contains("Failed"), "{line}");
        assert!(line.contains("tests/a.rs:"), "{line}");
        assert!(line.contains("added"), "{line}");

        let summary_only = TestWeakeningCheck {
            passed: false,
            findings: vec![],
            summary: Some("assertion deleted".into()),
        };
        assert!(weakening_line(&summary_only).contains("assertion deleted"));

        let default_fail = TestWeakeningCheck {
            passed: false,
            findings: vec![],
            summary: None,
        };
        assert!(weakening_line(&default_fail).contains("weakened between Red and Green"));
    }
}
