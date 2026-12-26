//! Whether a test reproduced the problem before a code fix (`FixReproductionStatus`): the
//! Runner finds it out while it works on the fix, writes it into the pull request and sends
//! it along, and the server keeps it with the pull request.

use serde_json::{json, Map, Value};

/// The longest path of a test that is kept.
pub const MAX_TEST_FILE_LENGTH: usize = 500;
/// The longest command that is kept.
pub const MAX_COMMAND_LENGTH: usize = 500;
/// The most that is kept of what a run of the test wrote.
pub const MAX_OUTPUT_LENGTH: usize = 1_000;
/// The longest reason that is kept.
pub const MAX_REASON_LENGTH: usize = 1_000;
/// The most findings of a weakened test that are kept.
pub const MAX_FINDINGS: usize = 20;
/// The longest text of one finding.
pub const MAX_FINDING_LENGTH: usize = 300;
/// The longest summary of a check.
pub const MAX_CHECK_SUMMARY_LENGTH: usize = 500;
/// The longest time a run of the test names.
const MAX_OBSERVED_AT_LENGTH: usize = 64;

/// What became of the reproduction (`FixReproductionStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixReproductionStatus {
    /// A test failed on the base code and passed with the fix.
    VerifiedRedToGreen,
    /// No test did.
    NotReproduced,
    /// The Runner runs no commands, so none was tried.
    Skipped,
}

impl FixReproductionStatus {
    /// Its name, as it is kept and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedRedToGreen => "VerifiedRedToGreen",
            Self::NotReproduced => "NotReproduced",
            Self::Skipped => "Skipped",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Self::VerifiedRedToGreen, Self::NotReproduced, Self::Skipped]
            .into_iter()
            .find(|status| status.as_str() == name)
    }
}

/// How a test was weakened (`TestWeakeningFindingKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TestWeakeningKind {
    /// It is gone, or empty.
    TestFileDeleted,
    /// It is skipped.
    SkipDirectiveAdded,
    /// It checks less.
    AssertionsReduced,
    /// One of its cases is gone.
    TestCaseRemoved,
    /// It checks nothing.
    EmptyOrTrivialTest,
    /// It hides an error.
    SwallowedExceptionAdded,
}

impl TestWeakeningKind {
    const ALL: [Self; 6] = [
        Self::TestFileDeleted,
        Self::SkipDirectiveAdded,
        Self::AssertionsReduced,
        Self::TestCaseRemoved,
        Self::EmptyOrTrivialTest,
        Self::SwallowedExceptionAdded,
    ];

    /// Its name, as it is kept and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TestFileDeleted => "TestFileDeleted",
            Self::SkipDirectiveAdded => "SkipDirectiveAdded",
            Self::AssertionsReduced => "AssertionsReduced",
            Self::TestCaseRemoved => "TestCaseRemoved",
            Self::EmptyOrTrivialTest => "EmptyOrTrivialTest",
            Self::SwallowedExceptionAdded => "SwallowedExceptionAdded",
        }
    }
}

/// One way in which a test was weakened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestWeakeningFinding {
    /// How.
    pub kind: TestWeakeningKind,
    /// The test.
    pub file_path: String,
    /// What was found, in a sentence.
    pub detail: String,
}

/// Whether the test was weakened between its failure and the fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestWeakeningCheck {
    /// Whether it was not.
    pub passed: bool,
    /// How it was.
    pub findings: Vec<TestWeakeningFinding>,
    /// The findings in a sentence.
    pub summary: Option<String>,
}

/// One run of the test: Red before the fix, or Green after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReproductionPhase {
    /// Whether it ended as it had to: failing for Red, passing for Green.
    pub confirmed: bool,
    /// The command's exit code.
    pub exit_code: Option<i64>,
    /// The end of what it wrote.
    pub summary: String,
    /// When it ran.
    pub observed_at: Option<String>,
    /// Whether it ran before the code was changed.
    pub ran_on_base_code: Option<bool>,
}

/// The test as it is in the pull request, run on the code as it was before the fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseCodeCheck {
    /// Whether it ran to its end.
    pub ran: bool,
    /// Whether it failed there, as it has to.
    pub failed_on_base: bool,
    /// The command's exit code.
    pub exit_code: Option<i64>,
    /// What came of it, in a sentence.
    pub summary: Option<String>,
}

/// Whether a test reproduced the problem before the fix, and how that is known
/// (`FixReproductionEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixReproductionEvidence {
    /// What became of it.
    pub status: FixReproductionStatus,
    /// The test.
    pub test_file: Option<String>,
    /// The command that runs it.
    pub command: Option<String>,
    /// Its run before the fix.
    pub red_phase: Option<ReproductionPhase>,
    /// Its run after the fix.
    pub green_phase: Option<ReproductionPhase>,
    /// Why the problem was not reproduced, or not tried.
    pub reason: Option<String>,
    /// Whether the test was weakened in between.
    pub test_weakening_check: Option<TestWeakeningCheck>,
    /// The final test on the code before the fix, when it was run there.
    pub base_code_check: Option<BaseCodeCheck>,
}

/// `text` on one line, without control characters, cut to `max` characters.
pub fn single_line(text: &str, max: usize) -> String {
    let words = without_control_characters(text, false);
    shorten(&words.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

/// `text` without control characters but with its lines, cut to `max` characters.
pub fn multi_line(text: &str, max: usize) -> String {
    let text = without_control_characters(text, true)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    shorten(text.trim(), max)
}

fn without_control_characters(text: &str, keep_lines: bool) -> String {
    text.chars()
        .filter(|character| !matches!(character, '\0' | '\u{7f}'))
        .map(|character| match character {
            '\n' | '\r' | '\t' if keep_lines => character,
            character if character.is_ascii_control() => ' ',
            character => character,
        })
        .collect()
}

/// `text`, with "..." at its end where it is longer than `max` characters.
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(3)).collect();
    format!("{kept}...")
}

/// The text `value` has under `key`, on one line; none where it says nothing.
fn line(value: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|text| single_line(text, max))
        .filter(|text| !text.is_empty())
}

/// The path in a repository that `value` names, or none where it is no such path.
fn file_path(value: Option<&Value>) -> Option<String> {
    let path = single_line(value?.as_str()?, usize::MAX).replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let stays_in_the_repository =
        !path.is_empty() && !path.starts_with('/') && path.split('/').all(|part| part != "..");
    stays_in_the_repository.then(|| path.chars().take(MAX_TEST_FILE_LENGTH).collect())
}

/// The whole number `value` is; a fraction is cut off, as `Math.trunc` does.
fn exit_code(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    value
        .as_i64()
        // Saturates, and what is no exit code is of no use to anyone.
        .or_else(|| value.as_f64().map(|code| code.trunc() as i64))
}

impl ReproductionPhase {
    fn parse(value: Option<&Value>) -> Option<Self> {
        let value = value?.as_object()?;
        Some(Self {
            confirmed: value.get("confirmed")?.as_bool()?,
            exit_code: exit_code(value.get("exitCode")),
            summary: value
                .get("summary")
                .and_then(Value::as_str)
                .map(|text| multi_line(text, MAX_OUTPUT_LENGTH))
                .unwrap_or_default(),
            observed_at: line(value, "observedAt", MAX_OBSERVED_AT_LENGTH),
            ran_on_base_code: value.get("ranOnBaseCode").and_then(Value::as_bool),
        })
    }

    fn to_json(&self) -> Value {
        let mut value = json!({
            "confirmed": self.confirmed,
            "exitCode": self.exit_code,
            "summary": self.summary,
        });
        if let Some(observed_at) = &self.observed_at {
            value["observedAt"] = json!(observed_at);
        }
        if let Some(ran_on_base_code) = self.ran_on_base_code {
            value["ranOnBaseCode"] = json!(ran_on_base_code);
        }
        value
    }
}

impl TestWeakeningCheck {
    fn parse(value: Option<&Value>) -> Option<Self> {
        let value = value?.as_object()?;
        let passed = value.get("passed")?.as_bool()?;
        let findings: Vec<TestWeakeningFinding> = value
            .get("findings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_FINDINGS)
            .filter_map(|finding| {
                let finding = finding.as_object()?;
                let name = finding.get("kind")?.as_str()?;
                Some(TestWeakeningFinding {
                    kind: TestWeakeningKind::ALL
                        .into_iter()
                        .find(|kind| kind.as_str() == name)?,
                    file_path: file_path(finding.get("filePath")).unwrap_or_default(),
                    detail: line(finding, "detail", MAX_FINDING_LENGTH)?,
                })
            })
            .collect();
        Some(Self {
            passed: passed && findings.is_empty(),
            findings,
            summary: line(value, "summary", MAX_CHECK_SUMMARY_LENGTH),
        })
    }

    fn to_json(&self) -> Value {
        let findings: Vec<Value> = self
            .findings
            .iter()
            .map(|finding| {
                json!({
                    "kind": finding.kind.as_str(),
                    "filePath": finding.file_path,
                    "detail": finding.detail,
                })
            })
            .collect();
        let mut value = json!({ "passed": self.passed, "findings": findings });
        if let Some(summary) = &self.summary {
            value["summary"] = json!(summary);
        }
        value
    }
}

impl BaseCodeCheck {
    fn parse(value: Option<&Value>) -> Option<Self> {
        let value = value?.as_object()?;
        Some(Self {
            ran: value.get("ran")?.as_bool()?,
            failed_on_base: value.get("failedOnBase")?.as_bool()?,
            exit_code: exit_code(value.get("exitCode")),
            summary: line(value, "summary", MAX_CHECK_SUMMARY_LENGTH),
        })
    }

    fn to_json(&self) -> Value {
        let mut value = json!({ "ran": self.ran, "failedOnBase": self.failed_on_base });
        if let Some(exit_code) = self.exit_code {
            value["exitCode"] = json!(exit_code);
        }
        if let Some(summary) = &self.summary {
            value["summary"] = json!(summary);
        }
        value
    }
}

impl FixReproductionEvidence {
    /// Evidence of `status` with nothing but a `reason`.
    pub fn without_a_test(status: FixReproductionStatus, reason: &str) -> Self {
        Self {
            status,
            test_file: None,
            command: None,
            red_phase: None,
            green_phase: None,
            reason: Some(single_line(reason, MAX_REASON_LENGTH)),
            test_weakening_check: None,
            base_code_check: None,
        }
    }

    /// The evidence `value` holds, each text cleaned and cut, or none where it names no
    /// status this version knows (`parseFixReproductionEvidence`). What calls itself verified
    /// and is not (`why_not_verified`) is read as not reproduced.
    pub fn parse(value: &Value) -> Option<Self> {
        let value = value.as_object()?;
        let mut evidence = Self {
            status: FixReproductionStatus::from_name(value.get("status")?.as_str()?)?,
            test_file: file_path(value.get("reproductionTestFile")),
            command: line(value, "reproductionCommand", MAX_COMMAND_LENGTH),
            red_phase: ReproductionPhase::parse(value.get("redPhase")),
            green_phase: ReproductionPhase::parse(value.get("greenPhase")),
            reason: line(value, "reason", MAX_REASON_LENGTH),
            test_weakening_check: TestWeakeningCheck::parse(value.get("testWeakeningCheck")),
            base_code_check: BaseCodeCheck::parse(value.get("baseBranchCheck")),
        };
        if evidence.status == FixReproductionStatus::VerifiedRedToGreen {
            if let Some(why) = evidence.why_not_verified() {
                evidence.status = FixReproductionStatus::NotReproduced;
                evidence.reason.get_or_insert(why);
            }
        }
        Some(evidence)
    }

    /// Why this evidence does not show that a test failed before the fix and passes with it:
    /// one of the two runs is missing, the test was weakened in between, or it passes on the
    /// code before the fix as well.
    fn why_not_verified(&self) -> Option<String> {
        let confirmed =
            |phase: &Option<ReproductionPhase>| phase.as_ref().is_some_and(|phase| phase.confirmed);
        if !confirmed(&self.red_phase) || !confirmed(&self.green_phase) {
            return Some("Both confirmed Red (failing before fix) and Green (passing after fix) phases are required for VerifiedRedToGreen.".to_string());
        }
        if let Some(check) = self
            .test_weakening_check
            .as_ref()
            .filter(|check| !check.passed)
        {
            return Some(check.summary.clone().unwrap_or_else(|| {
                "Test-weakening check failed between Red and Green.".to_string()
            }));
        }
        let check = self
            .base_code_check
            .as_ref()
            .filter(|check| check.ran && !check.failed_on_base)?;
        Some(check.summary.clone().unwrap_or_else(|| {
            "Final reproduction test passed on unmodified base code.".to_string()
        }))
    }

    /// The evidence with each text it holds changed by `change`.
    pub fn map_texts(mut self, change: impl Fn(&str) -> String) -> Self {
        let texts = [&mut self.test_file, &mut self.command, &mut self.reason]
            .into_iter()
            .flatten()
            .chain(
                [&mut self.red_phase, &mut self.green_phase]
                    .into_iter()
                    .flatten()
                    .map(|phase| &mut phase.summary),
            );
        for text in texts {
            *text = change(text);
        }
        if let Some(check) = &mut self.test_weakening_check {
            for finding in &mut check.findings {
                finding.file_path = change(&finding.file_path);
                finding.detail = change(&finding.detail);
            }
            check.summary = check.summary.as_deref().map(&change);
        }
        if let Some(check) = &mut self.base_code_check {
            check.summary = check.summary.as_deref().map(&change);
        }
        self
    }

    /// The evidence as it is sent and kept, under Node's names.
    pub fn to_json(&self) -> Value {
        let mut value = json!({ "status": self.status.as_str() });
        for (key, text) in [
            ("reproductionTestFile", &self.test_file),
            ("reproductionCommand", &self.command),
            ("reason", &self.reason),
        ] {
            if let Some(text) = text {
                value[key] = json!(text);
            }
        }
        for (key, part) in [
            (
                "redPhase",
                self.red_phase.as_ref().map(ReproductionPhase::to_json),
            ),
            (
                "greenPhase",
                self.green_phase.as_ref().map(ReproductionPhase::to_json),
            ),
            (
                "testWeakeningCheck",
                self.test_weakening_check
                    .as_ref()
                    .map(TestWeakeningCheck::to_json),
            ),
            (
                "baseBranchCheck",
                self.base_code_check.as_ref().map(BaseCodeCheck::to_json),
            ),
        ] {
            if let Some(part) = part {
                value[key] = part;
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verified() -> Value {
        json!({
            "status": "VerifiedRedToGreen",
            "reproductionTestFile": "src/total.test.ts",
            "reproductionCommand": "npx jest src/total.test.ts",
            "redPhase": {
                "confirmed": true,
                "exitCode": 1,
                "summary": "1 failed",
                "observedAt": "2026-12-25T10:00:00.000Z",
                "ranOnBaseCode": true,
            },
            "greenPhase": { "confirmed": true, "exitCode": 0, "summary": "1 passed" },
            "testWeakeningCheck": { "passed": true, "findings": [], "summary": "Passed." },
            "baseBranchCheck": { "ran": true, "failedOnBase": true, "exitCode": 1 },
        })
    }

    /// `verified()` with `part` in place of what it has under `key`.
    fn verified_but(key: &str, part: Value) -> Value {
        let mut value = verified();
        value[key] = part;
        value
    }

    #[test]
    fn evidence_is_read_as_it_was_written() {
        let evidence = FixReproductionEvidence::parse(&verified());
        assert_eq!(
            evidence.map(|evidence| evidence.to_json()),
            Some(verified())
        );
        let skipped = FixReproductionEvidence::without_a_test(
            FixReproductionStatus::Skipped,
            "This Runner runs\nno commands.",
        );
        assert_eq!(
            skipped.to_json(),
            json!({ "status": "Skipped", "reason": "This Runner runs no commands." })
        );
        assert_eq!(
            FixReproductionEvidence::parse(&skipped.to_json()),
            Some(skipped)
        );
    }

    #[test]
    fn what_calls_itself_verified_and_is_not_is_read_as_not_reproduced() {
        for (key, part, reason) in [
            (
                "redPhase",
                Value::Null,
                "Both confirmed Red (failing before fix) and Green (passing after fix) phases are required for VerifiedRedToGreen.",
            ),
            (
                "greenPhase",
                json!({ "confirmed": false, "exitCode": 1, "summary": "" }),
                "Both confirmed Red (failing before fix) and Green (passing after fix) phases are required for VerifiedRedToGreen.",
            ),
            (
                "testWeakeningCheck",
                json!({ "passed": false, "findings": [] }),
                "Test-weakening check failed between Red and Green.",
            ),
            (
                "testWeakeningCheck",
                json!({
                    "passed": true,
                    "findings": [{
                        "kind": "SkipDirectiveAdded",
                        "filePath": "src/total.test.ts",
                        "detail": "Added .skip",
                    }],
                    "summary": "It is skipped now.",
                }),
                "It is skipped now.",
            ),
            (
                "baseBranchCheck",
                json!({ "ran": true, "failedOnBase": false, "exitCode": 0 }),
                "Final reproduction test passed on unmodified base code.",
            ),
        ] {
            let read = FixReproductionEvidence::parse(&verified_but(key, part));
            assert_eq!(
                read.map(|evidence| (evidence.status, evidence.reason)),
                Some((
                    FixReproductionStatus::NotReproduced,
                    Some(reason.to_string())
                )),
                "{key}"
            );
        }
        // A check that did not run to its end says nothing against it.
        let unchecked = verified_but(
            "baseBranchCheck",
            json!({ "ran": false, "failedOnBase": false }),
        );
        assert_eq!(
            FixReproductionEvidence::parse(&unchecked).map(|evidence| evidence.status),
            Some(FixReproductionStatus::VerifiedRedToGreen)
        );
    }

    #[test]
    fn what_is_no_evidence_is_left_out_and_long_texts_are_cut() -> Result<(), &'static str> {
        for value in [
            Value::Null,
            json!([]),
            json!({}),
            json!({ "status": "Reproduced" }),
        ] {
            assert_eq!(FixReproductionEvidence::parse(&value), None, "{value}");
        }
        let read = FixReproductionEvidence::parse(&json!({
            "status": "NotReproduced",
            "reproductionTestFile": "../outside.test.ts",
            "reproductionCommand": format!("npm test {}", "a".repeat(900)),
            "redPhase": { "confirmed": "yes" },
            "greenPhase": {
                "confirmed": false,
                "exitCode": 2.7,
                "summary": format!("one\0\r\ntwo\u{1b}[0m{}", "b".repeat(2_000)),
            },
            "reason": "one\n  two\u{7}three",
            "testWeakeningCheck": {
                "passed": false,
                "findings": [
                    { "kind": "Unknown", "detail": "left out" },
                    { "kind": "AssertionsReduced", "filePath": "/etc/total.test.ts", "detail": "kept" },
                    { "kind": "AssertionsReduced", "filePath": "a.test.ts" },
                ],
            },
        }));
        let read = read.ok_or("the evidence was not read")?;
        assert_eq!(read.test_file, None);
        assert_eq!(
            read.command.as_deref().map(|text| text.chars().count()),
            Some(MAX_COMMAND_LENGTH)
        );
        assert!(read.command.is_some_and(|text| text.ends_with("a...")));
        assert_eq!(read.red_phase, None);
        let green = read.green_phase.unwrap_or(ReproductionPhase {
            confirmed: true,
            exit_code: None,
            summary: String::new(),
            observed_at: None,
            ran_on_base_code: None,
        });
        assert_eq!((green.confirmed, green.exit_code), (false, Some(2)));
        assert!(green.summary.starts_with("one\ntwo [0mbbb"));
        assert_eq!(green.summary.chars().count(), MAX_OUTPUT_LENGTH);
        assert_eq!(read.reason.as_deref(), Some("one two three"));
        assert_eq!(
            read.test_weakening_check.map(|check| check.findings),
            Some(vec![TestWeakeningFinding {
                kind: TestWeakeningKind::AssertionsReduced,
                file_path: String::new(),
                detail: "kept".to_string(),
            }])
        );
        Ok(())
    }

    #[test]
    fn every_text_of_the_evidence_is_changed() {
        let value = json!({
            "status": "NotReproduced",
            "reproductionTestFile": "key.test.ts",
            "reproductionCommand": "npm test key",
            "redPhase": { "confirmed": true, "exitCode": 1, "summary": "key" },
            "greenPhase": { "confirmed": false, "exitCode": 1, "summary": "key" },
            "reason": "key",
            "testWeakeningCheck": {
                "passed": false,
                "findings": [{
                    "kind": "TestCaseRemoved",
                    "filePath": "key.test.ts",
                    "detail": "key",
                }],
                "summary": "key",
            },
            "baseBranchCheck": { "ran": false, "failedOnBase": false, "summary": "key" },
        });
        let changed = FixReproductionEvidence::parse(&value)
            .map(|evidence| evidence.map_texts(|text| text.replace("key", "[hidden]")))
            .map(|evidence| evidence.to_json().to_string())
            .unwrap_or_default();
        assert!(!changed.contains("key"), "{changed}");
        assert_eq!(changed.matches("[hidden]").count(), 9, "{changed}");
    }
}
