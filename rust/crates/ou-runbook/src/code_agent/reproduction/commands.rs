//! What the reproduction check reads in a path and in a shell command: whether a file is a
//! test, which tests a command runs, and whether its exit code is theirs.

use regex_automata::meta::Regex;
use std::sync::LazyLock;

/// Folders of tests, in lower case.
const TEST_FOLDER: &str = r"(?:^|/)(?:__tests__|tests?|specs?|e2e)/";
/// The names of tests in lower case: `total.test.ts`, `total_test.go`, `test_total.py`.
const TEST_NAME: &str = r"(?:[._](?:test|spec)\.[a-z0-9]{1,5}|^test_.+\.py|^(?:test|repro|reproduction)\.(?:[cm]?[jt]sx?|py|go|rb|rs|sh)|^repro.*\.(?:[cm]?[jt]s|py|go|rb|rs|sh))$";
/// The names of tests that begin a word with a capital letter: `CreditTest.java`, and not
/// `Latest.java`.
const TEST_CLASS_NAME: &str =
    r"(?:(?:Tests?|Spec|IT)\.(?:java|kt|scala)|Test\.php|Tests?\.(?:cs|swift))$";

/// What runs tests.
const TEST_RUNNERS: [&str; 15] = [
    r"(?i)\b(?:jest|vitest|mocha|ava|tap|jasmine|karma|playwright|cypress)\b",
    r"(?i)\b(?:npm|yarn|pnpm|bun|deno|make|just|composer|bazel|swift|dart|flutter|turbo|nx)\s+(?:\S+\s+)*tests?(?:[:-]\S*)?(?:\s|$)",
    r"(?i)\b(?:npm|yarn|pnpm)\s+t(?:\s|$)",
    r"(?i)\bnode\s.*--test\b",
    r"(?i)\b(?:pytest|py\.test|nosetests|tox)\b",
    r"(?i)\bpython3?\s+-m\s+unittest\b",
    r"(?i)\bgo\s+test\b",
    r"(?i)\bcargo\s+(?:test|nextest)\b",
    r"(?i)\b(?:mvn|mvnw|gradle|gradlew|sbt)\s.*test\b",
    r"(?i)\b(?:rspec|minitest)\b",
    r"(?i)\b(?:rake|rails)\s+test\b",
    r"(?i)\b(?:phpunit|pest)\b",
    r"(?i)\bdotnet\s+test\b",
    r"(?i)\bmix\s+test\b",
    r"(?i)\bctest\b",
];

/// What runs no tests, whatever it names: it installs, formats, looks at or moves files.
const NO_TEST_RUNNERS: [&str; 6] = [
    r"(?i)^(?:npm|yarn|pnpm|bun)\s+(?:ci|install|i|add|remove|uninstall|audit|outdated|ls|list|view|why)\b",
    r"(?i)^(?:pip|pip3|uv|uv\s+pip|poetry|pipenv|gem|bundle|composer|brew|apt|apt-get|apk)\s+(?:install|add|lock|show|sync|update)\b",
    r"(?i)^(?:npx\s+)?(?:eslint|prettier|tsc|mypy|flake8|ruff|black|isort|pylint|rubocop|gofmt|golangci-lint|clippy)\b",
    r"(?i)^(?:ls|cat|head|tail|grep|rg|find|wc|pwd|echo|printf|mkdir|rm|cp|mv|chmod|touch|git|sed|awk|less|more|nl|diff|stat|which|tee|sort|jq|curl|wget|ln|tar|cd|test|export|kill|ps)\b",
    r"(?i)^cargo\s+(?:build|check|clippy|fmt|add)\b",
    r"(?i)^go\s+(?:build|vet|mod|get|install)\b",
];

/// What runs a file that it is given.
const RUNTIME: &str =
    r"(?i)(?:^|[\s/])(?:node|tsx|ts-node|python|python3|ruby|php|bash|sh|deno|bun|perl)\s";
/// What only sets the stage for the commands after it.
const PREPARATION: &str = r"^(?:cd|pushd|export|unset|set|source|\.|echo|true)(?:\s|$)";
/// What passes on what it reads, and does not fail.
const PASSES_ON: &str = r"^(?:tail|cat|tee)(?:\s|$)";
/// A variable set for one command.
const ASSIGNMENT: &str = r#"^[A-Za-z_]\w*=(?:"[^"]*"|'[^']*'|\S*)\s+"#;

/// `patterns`, as one that matches where any of them does; a test sees that each is a
/// pattern.
struct Patterns(LazyLock<Option<Regex>>);

impl Patterns {
    fn is_match(&self, text: &str) -> bool {
        self.0.as_ref().is_some_and(|regex| regex.is_match(text))
    }
}

static IN_TEST_FOLDER: Patterns = Patterns(LazyLock::new(|| Regex::new(TEST_FOLDER).ok()));
static IS_TEST_NAME: Patterns = Patterns(LazyLock::new(|| Regex::new(TEST_NAME).ok()));
static IS_TEST_CLASS: Patterns = Patterns(LazyLock::new(|| Regex::new(TEST_CLASS_NAME).ok()));
static RUNS_TESTS: Patterns = Patterns(LazyLock::new(|| Regex::new_many(&TEST_RUNNERS).ok()));
static RUNS_NO_TESTS: Patterns = Patterns(LazyLock::new(|| Regex::new_many(&NO_TEST_RUNNERS).ok()));
static RUNS_A_FILE: Patterns = Patterns(LazyLock::new(|| Regex::new(RUNTIME).ok()));
static PREPARES: Patterns = Patterns(LazyLock::new(|| Regex::new(PREPARATION).ok()));
static ONLY_PASSES_ON: Patterns = Patterns(LazyLock::new(|| Regex::new(PASSES_ON).ok()));
static BEGINS_WITH_A_VARIABLE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(ASSIGNMENT).ok());

/// `path` from the root of the repository, with `/` between its parts.
pub(super) fn repository_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    path.split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>()
        .join("/")
}

/// The name of the file at `path`.
pub(super) fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether the file at `path` is a test, by its folder or its name.
pub(super) fn is_test_file(path: &str) -> bool {
    let path = repository_path(path);
    let lower = path.to_lowercase();
    IN_TEST_FOLDER.is_match(&lower)
        || IS_TEST_NAME.is_match(base_name(&lower))
        || IS_TEST_CLASS.is_match(base_name(&path))
}

/// Whether `command` names the file at `path`, by its path or its name alone.
pub(super) fn names_file(command: &str, path: &str) -> bool {
    let command = command.to_lowercase();
    let path = path.to_lowercase();
    let name = base_name(&path);
    // "test.js" is not what "contest.js" names.
    command.match_indices(name).any(|(at, _)| {
        !command[..at]
            .ends_with(|before: char| before.is_alphanumeric() || matches!(before, '_' | '-' | '.'))
    })
}

/// The last list of a shell command, which gives the command its exit code: the pipelines
/// that `&&` joins.
#[derive(Debug, Default)]
struct LastList {
    pipelines: Vec<Vec<String>>,
    /// Whether the exit code may be that of what `||` runs instead.
    has_alternative: bool,
    /// Whether a pipeline fails with any of its commands, and not only with its last.
    any_fails: bool,
}

impl LastList {
    /// Reads `command`; none where a quote in it is not closed.
    fn read(command: &str) -> Option<Self> {
        let mut last = Self::default();
        let mut list = Self::default();
        let mut pipeline = Vec::new();
        let mut current = String::new();
        let mut quote = None;
        let mut characters = command.chars().peekable();
        while let Some(character) = characters.next() {
            if let Some(open) = quote {
                current.push(character);
                if character == '\\' && open == '"' {
                    current.extend(characters.next());
                } else if character == open {
                    quote = None;
                }
                continue;
            }
            let next = characters.peek().copied();
            match character {
                '\'' | '"' => {
                    quote = Some(character);
                    current.push(character);
                }
                '\\' => {
                    // A line that goes on in the next.
                    if let Some(escaped) = characters.next().filter(|escaped| *escaped != '\n') {
                        current.push(character);
                        current.push(escaped);
                    }
                }
                // "2>&1" and "&>file" join nothing.
                '&' if next == Some('>') || current.ends_with(['>', '<']) => {
                    current.push(character);
                }
                '&' | '|' if next == Some(character) => {
                    characters.next();
                    list.has_alternative |= character == '|';
                    pipeline.push(std::mem::take(&mut current));
                    list.pipelines.push(std::mem::take(&mut pipeline));
                }
                '|' => {
                    if next == Some('&') {
                        characters.next();
                    }
                    pipeline.push(std::mem::take(&mut current));
                }
                ';' | '\n' | '&' => {
                    pipeline.push(std::mem::take(&mut current));
                    list.pipelines.push(std::mem::take(&mut pipeline));
                    last.replace_with(std::mem::take(&mut list));
                }
                _ => current.push(character),
            }
        }
        if quote.is_some() {
            return None;
        }
        pipeline.push(current);
        list.pipelines.push(pipeline);
        last.replace_with(list);
        last.any_fails = command.contains("pipefail");
        Some(last)
    }

    /// Takes the place of this list with `next`, when that runs anything.
    fn replace_with(&mut self, mut next: Self) {
        for pipeline in &mut next.pipelines {
            for command in pipeline.iter_mut() {
                *command = program_first(command);
            }
            pipeline.retain(|command| !command.is_empty());
        }
        next.pipelines.retain(|pipeline| !pipeline.is_empty());
        if !next.pipelines.is_empty() {
            *self = next;
        }
    }
}

/// `command` from its program on: without the brackets of a group and the variables set for
/// it.
fn program_first(command: &str) -> String {
    let mut command = command.trim_matches(|character: char| {
        character.is_whitespace() || matches!(character, '(' | ')' | '{' | '}')
    });
    while let Some(found) = BEGINS_WITH_A_VARIABLE
        .as_ref()
        .and_then(|regex| regex.find(command))
    {
        command = &command[found.end()..];
    }
    command.to_string()
}

/// Whether `command`, one of a shell's, runs tests: with a test runner, or by running one of
/// `test_files`.
fn runs_tests(command: &str, test_files: &[String]) -> bool {
    if RUNS_NO_TESTS.is_match(command) {
        return false;
    }
    let program = command.split_whitespace().next().unwrap_or_default();
    RUNS_TESTS.is_match(command)
        || test_files.iter().any(|file| {
            names_file(program, file)
                || (RUNS_A_FILE.is_match(command) && names_file(command, file))
        })
}

/// A shell command that runs tests, and what its exit code says about them.
#[derive(Debug)]
pub(super) struct TestCommand {
    /// The commands in it that run tests.
    tests: Vec<String>,
    /// The folder it goes to before.
    folder: String,
    /// Whether the tests passed when it exits with 0.
    shows_success: bool,
    /// Whether the tests failed when it exits with something else.
    shows_failure: bool,
}

impl TestCommand {
    /// Reads `command`; none where what gives it its exit code runs no tests. `test_files`
    /// are those known to be tests of the change.
    pub(super) fn read(command: &str, test_files: &[String]) -> Option<Self> {
        let list = LastList::read(command)?;
        let mut tests = Vec::new();
        let mut folder = String::new();
        let mut decides = false;
        let mut only_tests_fail = true;
        for pipeline in &list.pipelines {
            let last_test = pipeline
                .iter()
                .rposition(|command| runs_tests(command, test_files));
            let Some(last_test) = last_test else {
                // One that fails for its own reasons, as an installation does.
                let prepares = pipeline.iter().all(|command| PREPARES.is_match(command));
                only_tests_fail &= prepares;
                if let Some(to) = pipeline
                    .first()
                    .and_then(|command| command.strip_prefix("cd "))
                {
                    folder = repository_path(to.trim().trim_matches(['"', '\'']));
                }
                continue;
            };
            let after = &pipeline[last_test + 1..];
            decides |= after.is_empty()
                || (list.any_fails && after.iter().all(|command| ONLY_PASSES_ON.is_match(command)));
            tests.extend(
                pipeline
                    .iter()
                    .filter(|command| runs_tests(command, test_files))
                    .cloned(),
            );
        }
        let decides = decides && !list.has_alternative;
        (!tests.is_empty()).then_some(Self {
            tests,
            folder,
            shows_success: decides,
            shows_failure: decides && only_tests_fail,
        })
    }

    /// Whether the tests passed, by the command's exit code.
    pub(super) fn passed(&self, exit_code: Option<i32>) -> bool {
        self.shows_success && exit_code == Some(0)
    }

    /// Whether the tests failed, by the command's exit code. 126 and 127 are the shell's: the
    /// program could not be run, or was not found.
    pub(super) fn failed(&self, exit_code: Option<i32>) -> bool {
        self.shows_failure && exit_code.is_some_and(|code| !matches!(code, 0 | 126 | 127))
    }

    /// Whether the command runs one of `test_files`: it names one, or it names no other test
    /// and no folder (as `is_folder` knows them) without any of them.
    pub(super) fn covers(&self, test_files: &[String], is_folder: &dyn Fn(&str) -> bool) -> bool {
        let names = |command: &String| test_files.iter().any(|file| names_file(command, file));
        if self.tests.iter().any(names) {
            return true;
        }
        let words: Vec<&str> = self
            .tests
            .iter()
            .flat_map(|command| command.split_whitespace())
            .map(|word| word.trim_matches(['"', '\'', '`', '(', ')', ',']))
            .filter(|word| !word.starts_with(['-', '/', '@', '$']) && !word.contains("://"))
            .collect();
        let names_another = words
            .iter()
            .any(|word| base_name(word).contains('.') && is_test_file(word));
        if names_another {
            return false;
        }
        let folders: Vec<String> = words
            .iter()
            // Go's "./..." is a folder with all that is in it.
            .map(|word| word.strip_suffix("...").unwrap_or(word))
            .filter(|word| word.contains('/') && !word.contains(".."))
            .map(|word| repository_path(&format!("{}/{word}", self.folder)))
            .filter(|folder| folder.is_empty() || is_folder(folder))
            .collect();
        folders.is_empty()
            || folders.iter().any(|folder| {
                folder.is_empty()
                    || test_files
                        .iter()
                        .any(|file| file.starts_with(&format!("{folder}/")))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_is_one() {
        for patterns in [
            &IN_TEST_FOLDER,
            &IS_TEST_NAME,
            &IS_TEST_CLASS,
            &RUNS_TESTS,
            &RUNS_NO_TESTS,
            &RUNS_A_FILE,
            &PREPARES,
            &ONLY_PASSES_ON,
        ] {
            assert!(patterns.0.is_some());
        }
        assert!(BEGINS_WITH_A_VARIABLE.is_some());
    }

    #[test]
    fn a_test_is_known_by_its_folder_or_its_name() {
        for file in [
            "src/cart/total.test.ts",
            "./src/cart/total.spec.tsx",
            "tests/checkout.js",
            "__tests__/orders.ts",
            "tests\\test_billing.py",
            "billing/test_charge.py",
            "billing/charge_test.py",
            "pkg/cart/total_test.go",
            "spec/models/order_spec.rb",
            "src/test/java/OrderTest.java",
            "app/OrderServiceIT.kt",
            "Shop/OrderTests.cs",
            "crates/core/tests/repro.rs",
            "scripts/deploy.test.sh",
            "repro.test.js",
            "test.js",
        ] {
            assert!(is_test_file(file), "{file}");
        }
        for file in [
            "src/cart/total.ts",
            "src/services/OrderService.ts",
            "src/integration/billing.ts",
            "pkg/cart/total.go",
            "billing/charge.py",
            "billing/Credit.java",
            "billing/Latest.cs",
            "contest.js",
            "package.json",
            "README.md",
            "",
        ] {
            assert!(!is_test_file(file), "{file}");
        }
    }

    #[test]
    fn a_command_that_runs_tests_is_told_from_one_that_only_names_them() {
        let tracked = ["tests/repro.test.js".to_string()];
        for command in [
            "npx jest tests/repro.test.js",
            "npm test",
            "npm run test:unit",
            "pnpm --filter api test",
            "CI=1 NODE_ENV='test' npm test",
            "vitest run src/cart.test.ts",
            "pytest tests/test_cart.py",
            "python3 -m unittest tests/test_cart.py",
            "go test ./pkg/cart/...",
            "cargo test",
            "cargo nextest run",
            "make test",
            "./gradlew :app:test",
            "node --test tests/repro.test.js",
            "node tests/repro.test.js",
            "./tests/repro.test.js",
            "npm run compile && npm test",
            "(cd api && npm test)",
        ] {
            assert!(TestCommand::read(command, &tracked).is_some(), "{command}");
        }
        for command in [
            "",
            "npm install",
            "npm install --save-dev jest",
            "npm ci",
            "pip install -r requirements.txt",
            "pip install pytest",
            "eslint src/cart.ts",
            "npx eslint tests/repro.test.js",
            "tsc --noEmit",
            "ls -la",
            "cat tests/repro.test.js",
            "sed -n '1,40p' tests/repro.test.js",
            "grep -rn jest package.json",
            "cat package.json | grep jest",
            "git status",
            "git add tests/repro.test.js",
            "cargo build",
            "go vet ./...",
            "npm test; git status",
            "echo 'npm test",
        ] {
            assert!(TestCommand::read(command, &tracked).is_none(), "{command}");
        }
    }

    #[test]
    fn an_exit_code_counts_only_when_it_is_the_tests() {
        for (command, success, failure) in [
            ("npm test", true, true),
            ("npm test 2>&1", true, true),
            ("cd packages/api && npx jest total", true, true),
            ("export CI=1; npm test\n", true, true),
            // The build or the installation may be what failed.
            ("npm run build && npm test", true, false),
            ("npm ci && npm test", true, false),
            ("npm test && npm run lint", true, false),
            // The exit code is that of another command.
            ("npm test 2>&1 | tail -50", false, false),
            ("npm test || true", false, false),
            ("set -o pipefail; npm test 2>&1 | tail -50", true, true),
            ("set -o pipefail; npm test 2>&1 | grep Tests", false, false),
        ] {
            let read = TestCommand::read(command, &[]);
            assert_eq!(
                read.as_ref()
                    .map(|read| (read.passed(Some(0)), read.failed(Some(1)))),
                Some((success, failure)),
                "{command}"
            );
            // Not found, not to be run, and stopped.
            for exit_code in [Some(126), Some(127), None] {
                assert!(
                    !read.as_ref().is_some_and(|read| read.failed(exit_code)),
                    "{command}"
                );
            }
        }
    }

    #[test]
    fn a_command_covers_the_test_it_names_and_no_other() {
        let tests = ["packages/api/tests/cart.test.ts".to_string()];
        let folders = ["packages/api", "packages/api/tests", "packages/web", "test"];
        for (command, covers) in [
            ("npx jest packages/api/tests/cart.test.ts", true),
            ("cd packages/api && npx jest tests/cart.test.ts", true),
            ("npx jest cart.test.ts", true),
            ("npm test", true),
            ("npx jest ./packages/api/", true),
            ("cd packages/api && npx jest ./tests", true),
            ("go test ./...", true),
            ("npm --prefix packages/api test", true),
            ("npx jest src/unknown", true),
            ("npx jest packages/api/tests/other.test.ts", false),
            ("npx jest packages/web/", false),
            ("go test ./packages/web/...", false),
            ("npm --prefix packages/web test", false),
        ] {
            let read = TestCommand::read(command, &tests);
            assert_eq!(
                read.map(|read| read.covers(&tests, &|folder| folders.contains(&folder))),
                Some(covers),
                "{command}"
            );
        }
    }
}
