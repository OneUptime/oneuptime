//! Whether a test was weakened between its failure and the fix (`TestWeakeningGuard`): it is
//! gone, skipped, checks less, or hides an error.

use super::commands::repository_path;
use ou_code_host::reproduction::{
    TestWeakeningCheck, TestWeakeningFinding, TestWeakeningKind, MAX_FINDINGS,
};
use regex_automata::meta::Regex;
use std::sync::LazyLock;

/// What skips a test, and how a finding names it.
const SKIPS: [(&str, &str); 8] = [
    (
        ".skip / .todo directive",
        r"\b(?:it|test|describe|context|suite)\.(?:skip|todo|fixme)\s*\(",
    ),
    (
        "xit / xtest / xdescribe directive",
        r"\b(?:xit|xtest|xdescribe|xcontext|pending)\s*\(",
    ),
    (
        "pytest skip/xfail directive",
        r"@pytest\.mark\.(?:skip|skipif|xfail)\b|\bpytest\.(?:skip|xfail)\s*\(",
    ),
    (
        "unittest skip directive",
        r"@unittest\.skip(?:If|Unless)?\b|\bself\.skipTest\s*\(",
    ),
    ("Go t.Skip directive", r"\bt\.Skip(?:f|Now)?\s*\("),
    ("Rust #[ignore] directive", r"#\s*\[\s*ignore\b"),
    (
        "Java/C# @Disabled/@Ignore directive",
        r"@(?:Disabled|Ignore)\b|\[Ignore\b",
    ),
    (
        "Ruby skip directive",
        r#"(?m)(?:^|[^.\w])skip\s*(?:\(|["'])"#,
    ),
];

/// What checks something in a test.
const ASSERTIONS: [&str; 13] = [
    r"\bexpect\s*\(",
    r"\bexpectTypeOf\s*\(",
    r"\bassert(?:\.\w+)?\s*\(",
    r"\bassert(?:_eq|_ne)?!\s*\(",
    r"\bdebug_assert(?:_eq|_ne)?!\s*\(",
    r"\bself\.assert\w+\s*\(",
    r"\b(?:Assertions\.)?assert[A-Z]\w*\s*\(",
    r"\bassertThat\s*\(",
    r"\bpytest\.raises\s*\(",
    r"(?m)(?:^|[;\n])[ \t]*assert\s+(?:[^=\s]|$)",
    r"\b(?:require|assert)\.[A-Z]\w*\s*\(",
    r"\bt\.(?:Error|Errorf|Fatal|Fatalf|Fail|FailNow)\s*\(",
    r"\.should\b",
];

/// What begins a case of a test.
const TEST_CASES: [&str; 5] = [
    r"\b(?:it|test)(?:\.\w+)?\s*\(",
    r"(?m)^\s*(?:async\s+)?def\s+test_\w+\s*\(",
    r"(?m)^\s*func\s+Test\w+\s*\(",
    r"#\s*\[\s*(?:tokio::)?test\b",
    r"@Test\b",
];

/// What checks nothing.
const CHECKS_NOTHING: [(&str, &str); 4] = [
    (
        "empty test body",
        r"\b(?:it|test)\s*\([^)]*,\s*(?:async\s*)?(?:\([^)]*\)\s*=>|function\s*\([^)]*\))\s*\{\s*\}\s*\)",
    ),
    (
        "empty Python test body",
        r"def\s+test_\w+\s*\([^)]*\)\s*:\s*\n[ \t]*(?:pass|\.\.\.)[ \t]*(?:\n|$)",
    ),
    (
        "empty Go test body",
        r"func\s+Test\w+\s*\([^)]*\)\s*\{\s*\}",
    ),
    (
        "trivial tautology assertion",
        r#"(?m)\bexpect\s*\(\s*(?:true|1|"ok"|'ok')\s*\)\s*\.\s*(?:toBe|toEqual|toStrictEqual)\s*\(\s*(?:true|1|"ok"|'ok')\s*\)|\bexpect\s*\(\s*true\s*\)\s*\.\s*toBeTruthy\s*\(\s*\)|(?:^|[;\n])[ \t]*assert\s+True\b|\bassert!?\s*\(\s*true\s*\)|\bassert_eq!\s*\(\s*true\s*,\s*true\s*\)"#,
    ),
];

/// What hides an error.
const HIDES_AN_ERROR: [(&str, &str); 2] = [
    ("empty catch block", r"\bcatch\s*(?:\([^)]*\))?\s*\{\s*\}"),
    (
        "empty Python except block",
        r"\bexcept(?:\s+[^:\n]+)?\s*:\s*\n[ \t]*(?:pass|\.\.\.)\b",
    ),
];

/// Rules with the names a finding gives them; a test sees that each is a pattern.
type Rules = LazyLock<Vec<(&'static str, Regex)>>;

fn rules(rules: &[(&'static str, &str)]) -> Vec<(&'static str, Regex)> {
    rules
        .iter()
        .filter_map(|(name, pattern)| Some((*name, Regex::new(pattern).ok()?)))
        .collect()
}

fn unnamed(patterns: &[&'static str]) -> Vec<(&'static str, Regex)> {
    let named: Vec<(&'static str, &str)> = patterns
        .iter()
        .map(|pattern| (*pattern, *pattern))
        .collect();
    rules(&named)
}

static SKIP_RULES: Rules = LazyLock::new(|| rules(&SKIPS));
static ASSERTION_RULES: Rules = LazyLock::new(|| unnamed(&ASSERTIONS));
static TEST_CASE_RULES: Rules = LazyLock::new(|| unnamed(&TEST_CASES));
static EMPTY_RULES: Rules = LazyLock::new(|| rules(&CHECKS_NOTHING));
static HIDING_RULES: Rules = LazyLock::new(|| rules(&HIDES_AN_ERROR));

/// How often any of `rules` is found in `source`.
fn count(rules: &Rules, source: &str) -> usize {
    rules
        .iter()
        .map(|(_, rule)| rule.find_iter(source).count())
        .sum()
}

/// A test when it failed, and now.
#[derive(Debug, Clone, Copy)]
pub(super) struct TestSnapshot<'a> {
    /// Where it is.
    pub(super) path: &'a str,
    /// Its text when it failed.
    pub(super) red: &'a str,
    /// Its text now; none when it is gone.
    pub(super) now: Option<&'a str>,
}

/// Compares `tests`, as they failed, with what they are now: whether none of them was
/// weakened, and how each that was (`TestWeakeningGuard`).
pub(super) fn check_snapshots(tests: &[TestSnapshot<'_>]) -> TestWeakeningCheck {
    let mut findings: Vec<TestWeakeningFinding> = Vec::new();
    for test in tests {
        let file_path = repository_path(test.path);
        for (kind, detail) in weakened(test, &file_path) {
            findings.push(TestWeakeningFinding {
                kind,
                file_path: file_path.clone(),
                detail,
            });
        }
    }
    findings.truncate(MAX_FINDINGS);
    let summary = if findings.is_empty() {
        "Passed: reproduction test was not weakened between Red and Green.".to_string()
    } else {
        let each: Vec<String> = findings
            .iter()
            .map(|finding| format!("{}: {}", finding.file_path, finding.detail))
            .collect();
        format!("Test weakening detected: {}", each.join("; "))
    };
    TestWeakeningCheck {
        passed: findings.is_empty(),
        findings,
        summary: Some(summary),
    }
}

/// How `test`, the file at `path`, was weakened.
fn weakened(test: &TestSnapshot<'_>, path: &str) -> Vec<(TestWeakeningKind, String)> {
    let Some(now) = test.now.filter(|now| !now.trim().is_empty()) else {
        return vec![(
            TestWeakeningKind::TestFileDeleted,
            "Reproduction test file was deleted or emptied between Red and Green.".to_string(),
        )];
    };
    if now == test.red {
        return Vec::new();
    }
    let red = without_comments(test.red, path);
    let now = without_comments(now, path);
    let more_of = |rules: &Rules, kind: TestWeakeningKind, verb: &str| {
        rules
            .iter()
            .filter_map(|(name, rule)| {
                let before = rule.find_iter(&red).count();
                let after = rule.find_iter(&now).count();
                (after > before).then(|| {
                    let detail =
                        format!("{verb} {name} ({before} -> {after}) between Red and Green.");
                    (kind, detail)
                })
            })
            .collect::<Vec<_>>()
    };
    let fewer_of = |rules: &Rules, kind: TestWeakeningKind, what: &str| {
        let before = count(rules, &red);
        let after = count(rules, &now);
        (after < before).then(|| {
            let detail = format!("{what} count dropped from {before} (Red) to {after} (Green).");
            (kind, detail)
        })
    };
    let mut found = more_of(&SKIP_RULES, TestWeakeningKind::SkipDirectiveAdded, "Added");
    found.extend(fewer_of(
        &ASSERTION_RULES,
        TestWeakeningKind::AssertionsReduced,
        "Assertion",
    ));
    found.extend(fewer_of(
        &TEST_CASE_RULES,
        TestWeakeningKind::TestCaseRemoved,
        "Test case",
    ));
    found.extend(more_of(
        &EMPTY_RULES,
        TestWeakeningKind::EmptyOrTrivialTest,
        "Introduced",
    ));
    found.extend(more_of(
        &HIDING_RULES,
        TestWeakeningKind::SwallowedExceptionAdded,
        "Introduced",
    ));
    found
}

/// `source`, the text of the file at `path`, without its comments: an assertion that was
/// commented out checks nothing.
fn without_comments(source: &str, path: &str) -> String {
    let path = path.to_lowercase();
    let hash_comments = [".py", ".rb", ".ex", ".exs", ".sh"]
        .iter()
        .any(|extension| path.ends_with(extension));
    let mut kept = String::with_capacity(source.len());
    let mut quote = None;
    let mut characters = source.chars().peekable();
    while let Some(character) = characters.next() {
        if let Some(open) = quote {
            kept.push(character);
            if character == '\\' {
                kept.extend(characters.next());
            } else if character == open || (character == '\n' && open != '`') {
                // What is no string, as an apostrophe in a text or a lifetime, ends with its
                // line.
                quote = None;
            }
            continue;
        }
        let next = characters.peek().copied();
        match character {
            '\'' | '"' | '`' => {
                quote = Some(character);
                kept.push(character);
            }
            '#' if hash_comments => skip_line(&mut characters),
            '/' if !hash_comments && next == Some('/') => skip_line(&mut characters),
            '/' if !hash_comments && next == Some('*') => {
                characters.next();
                let mut before = ' ';
                for inside in characters.by_ref() {
                    if before == '*' && inside == '/' {
                        break;
                    }
                    if inside == '\n' {
                        kept.push('\n');
                    }
                    before = inside;
                }
            }
            _ => kept.push(character),
        }
    }
    kept
}

/// Goes on to the end of the line.
fn skip_line(characters: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while characters.next_if(|character| *character != '\n').is_some() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: &str = "import { total } from './total';\ndescribe('total', () => {\n  it('handles missing item', () => {\n    expect(total([undefined])).toBe(0);\n    expect(total([])).toBe(0);\n  });\n});\n";

    /// The kinds found in the test at `path` that was `red` and is `now`.
    fn kinds(path: &str, red: &str, now: Option<&str>) -> Vec<&'static str> {
        check_snapshots(&[TestSnapshot { path, red, now }])
            .findings
            .iter()
            .map(|finding| finding.kind.as_str())
            .collect()
    }

    #[test]
    fn every_rule_is_a_pattern() {
        assert_eq!(SKIP_RULES.len(), SKIPS.len());
        assert_eq!(ASSERTION_RULES.len(), ASSERTIONS.len());
        assert_eq!(TEST_CASE_RULES.len(), TEST_CASES.len());
        assert_eq!(EMPTY_RULES.len(), CHECKS_NOTHING.len());
        assert_eq!(HIDING_RULES.len(), HIDES_AN_ERROR.len());
    }

    #[test]
    fn a_test_that_is_the_same_or_checks_more_is_not_weakened() {
        let more = RED.replace(
            "expect(total([])).toBe(0);",
            "expect(total([])).toBe(0);\n    expect(total([{ price: 5 }])).toBe(5);",
        );
        let commented = format!("{RED}\n// expect(commentedOut).toBe(1)\n");
        for (red, now) in [(RED, RED), (RED, &more), (&commented, &more)] {
            let check = check_snapshots(&[TestSnapshot {
                path: "src/total.test.ts",
                red,
                now: Some(now),
            }]);
            assert!(check.passed, "{:?}", check.findings);
            assert_eq!(
                check.summary.as_deref(),
                Some("Passed: reproduction test was not weakened between Red and Green.")
            );
        }
    }

    #[test]
    fn a_test_that_is_skipped_is_weakened() {
        for (path, red, now) in [
            (
                "src/total.test.ts",
                RED,
                RED.replace("it('handles", "it.skip('handles"),
            ),
            (
                "src/total.test.ts",
                RED,
                RED.replace("describe('total", "xdescribe('total"),
            ),
            (
                "tests/test_total.py",
                "def test_none():\n    assert total([None]) == 0\n",
                "@pytest.mark.skip(reason=\"x\")\ndef test_none():\n    assert total([None]) == 0\n"
                    .to_string(),
            ),
            (
                "tests/test_total.py",
                "class T(TestCase):\n    def test_none(self):\n        self.assertEqual(total([None]), 0)\n",
                "class T(TestCase):\n    @unittest.skip(\"x\")\n    def test_none(self):\n        self.assertEqual(total([None]), 0)\n"
                    .to_string(),
            ),
            (
                "pkg/total_test.go",
                "func TestTotal(t *testing.T) { require.Equal(t, 0, Total(nil)) }",
                "func TestTotal(t *testing.T) { t.Skip(\"x\"); require.Equal(t, 0, Total(nil)) }"
                    .to_string(),
            ),
            (
                "tests/total_test.rs",
                "#[test]\nfn total_is_zero() { assert_eq!(total(&[]), 0); }",
                "#[test]\n#[ignore]\nfn total_is_zero() { assert_eq!(total(&[]), 0); }".to_string(),
            ),
            (
                "src/test/TotalTest.java",
                "@Test void total() { assertEquals(0, total(null)); }",
                "@Disabled @Test void total() { assertEquals(0, total(null)); }".to_string(),
            ),
            (
                "spec/total_spec.rb",
                "it 'is zero' do\n  total([]).should eq 0\nend",
                "it 'is zero' do\n  skip 'x'\n  total([]).should eq 0\nend".to_string(),
            ),
        ] {
            assert_eq!(
                kinds(path, red, Some(&now)),
                ["SkipDirectiveAdded"],
                "{now}"
            );
        }
    }

    #[test]
    fn a_test_that_checks_less_is_weakened() {
        for now in [
            RED.replace("expect(total([undefined])).toBe(0);", "total([undefined]);"),
            RED.replace(
                "expect(total([undefined]))",
                "// expect(total([undefined]))",
            ),
            RED.replace(
                "expect(total([undefined])).toBe(0);",
                "/* it doesn't work:\n expect(total([undefined])).toBe(0); */",
            ),
            // An apostrophe in a text opens no string that hides the comment after it.
            RED.replace(
                "expect(total([undefined])).toBe(0);",
                "render(<p>Don't</p>);\n    // expect(total([undefined])).toBe(0);",
            ),
        ] {
            assert_eq!(
                kinds("src/total.test.ts", RED, Some(&now)),
                ["AssertionsReduced"],
                "{now}"
            );
        }
        assert_eq!(
            kinds(
                "tests/test_total.py",
                "def test_none():\n    assert total([None]) == 0\n",
                Some("def test_none():\n    # assert total([None]) == 0\n    total([None])\n"),
            ),
            ["AssertionsReduced"]
        );
    }

    #[test]
    fn a_test_that_is_gone_empty_or_hides_the_error_is_weakened() {
        for now in [None, Some(""), Some(" \n\t")] {
            assert_eq!(
                kinds("src/total.test.ts", RED, now),
                ["TestFileDeleted"],
                "{now:?}"
            );
        }
        assert_eq!(
            kinds(
                "src/total.test.ts",
                RED,
                Some("describe('total', () => {\n  it('handles missing item', () => {});\n});\n"),
            ),
            ["AssertionsReduced", "EmptyOrTrivialTest"]
        );
        assert_eq!(
            kinds(
                "src/total.test.ts",
                RED,
                Some(
                    &RED.replace("total([undefined])", "true")
                        .replace("toBe(0)", "toBe(true)")
                ),
            ),
            ["EmptyOrTrivialTest"]
        );
        assert_eq!(
            kinds(
                "src/total.test.ts",
                RED,
                Some(&RED.replace(
                    "expect(total([undefined])).toBe(0);",
                    "try { expect(total([undefined])).toBe(0); } catch (error) {}",
                )),
            ),
            ["SwallowedExceptionAdded"]
        );
        assert_eq!(
            kinds(
                "tests/test_total.py",
                "def test_none():\n    assert total([None]) == 0\n",
                Some("def test_none():\n    try:\n        assert total([None]) == 0\n    except Exception:\n        pass\n"),
            ),
            ["SwallowedExceptionAdded"]
        );
        assert_eq!(
            kinds(
                "pkg/total_test.go",
                "func TestTotal(t *testing.T) { require.Equal(t, 0, Total(nil)) }\nfunc TestNone(t *testing.T) { t.Fatal(\"x\") }",
                Some("func TestTotal(t *testing.T) { require.Equal(t, 0, Total(nil)); t.Fatal(\"x\") }"),
            ),
            ["TestCaseRemoved"]
        );
    }

    #[test]
    fn the_findings_are_named_with_their_file_and_counts() {
        let now = RED.replace("it('handles", "it.skip('handles");
        let check = check_snapshots(&[
            TestSnapshot {
                path: "./src/total.test.ts",
                red: RED,
                now: Some(&now),
            },
            TestSnapshot {
                path: "src/other.test.ts",
                red: RED,
                now: None,
            },
        ]);
        assert!(!check.passed);
        assert_eq!(
            check.summary.as_deref(),
            Some("Test weakening detected: src/total.test.ts: Added .skip / .todo directive (0 -> 1) between Red and Green.; src/other.test.ts: Reproduction test file was deleted or emptied between Red and Green.")
        );
    }
}
