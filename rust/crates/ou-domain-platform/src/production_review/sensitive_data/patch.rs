//! A pull request's patch, line by line, as the Sensitive data rules read it (Node's
//! `ProductionReview/SensitiveData/SensitiveDataPatch.ts` at `9d77202ce4e`).
//!
//! The rules read only what a change brings: the lines it adds, each with its number in the
//! file after the change, so a point names the line the author sees. The lines around them (a
//! hunk's context) are read too, for what an added line sits in - the resource block of a
//! Terraform setting, the CREATE TABLE of a column - but never make a point of their own.
//!
//! Everything here reads text a pull request's author wrote, so every line is held to
//! `SENSITIVE_DATA_LIMITS.max_line_read` code units and nothing is read by a pattern that
//! backtracks. Pure: no IO.

use ou_ai::production_review::diff::parse_hunk_header;
use ou_ai::production_review::sensitive_report::{NOT_SENSITIVE_MARKER, SENSITIVE_DATA_LIMITS};
use ou_data_classifier::js::{JsStr, JsString};

/// What a line of a hunk is (`PatchLineKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchLineKind {
    Added,
    Context,
    Removed,
}

/// One line of a hunk (`PatchLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchLine {
    pub kind: PatchLineKind,
    /// The line's text, without its +, - or space, held to `max_line_read` code units.
    pub text: String,
    /// Its number in the file after the change; 0 for a removed line.
    pub new_line: u64,
    /// Which hunk of the patch it is in, from 0.
    pub hunk: usize,
}

/// `readPatchLines`: the lines of a patch that a hunk holds, in order.
pub fn read_patch_lines(patch: Option<&str>) -> Vec<PatchLine> {
    let mut lines = Vec::new();
    let Some(patch) = patch.filter(|patch| !patch.is_empty()) else {
        return lines;
    };
    let mut new_line: u64 = 0;
    let mut hunk: Option<usize> = None;
    let mut in_hunk = false;
    for raw_line in patch.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with("@@") {
            let header = parse_hunk_header(line);
            // A header that is not one: nothing after it is read, until one is.
            in_hunk = header.is_some();
            if let Some(header) = header {
                hunk = Some(hunk.map_or(0, |hunk| hunk + 1));
                new_line = u64::from(header.head_start);
            }
            continue;
        }
        let Some(hunk) = hunk.filter(|_| in_hunk) else {
            continue;
        };
        let units = JsString::from(line);
        let units = units.as_js();
        let text = units
            .slice(1, SENSITIVE_DATA_LIMITS.max_line_read + 1)
            .to_string();
        match units.at(0) {
            // "\ No newline at end of file"
            Some(0x5c) => {}
            Some(0x2b) => {
                lines.push(PatchLine {
                    kind: PatchLineKind::Added,
                    text,
                    new_line,
                    hunk,
                });
                new_line += 1;
            }
            Some(0x2d) => lines.push(PatchLine {
                kind: PatchLineKind::Removed,
                text,
                new_line: 0,
                hunk,
            }),
            _ => {
                lines.push(PatchLine {
                    kind: PatchLineKind::Context,
                    text,
                    new_line,
                    hunk,
                });
                new_line += 1;
            }
        }
    }
    lines
}

/// `readNewLines`: the lines a change leaves in the file - added and context, in order - which
/// is what the file reads like after the change, where a hunk shows it.
pub fn read_new_lines(lines: &[PatchLine]) -> Vec<PatchLine> {
    lines
        .iter()
        .filter(|line| line.kind != PatchLineKind::Removed)
        .cloned()
        .collect()
}

/// What a comment of its own line starts with, in any language: //, #, --, /*, <!--, ;
const COMMENT_PUNCTUATION: &str = "/#*-;<!%'";

/// `isMarkerComment`: whether a line is a comment that carries the marker and nothing before it
/// - `// oneuptime:not-sensitive` on a line of its own, which marks the line under it.
fn is_marker_comment(text: &str) -> bool {
    let lower = JsString::from(text.to_lowercase());
    let Some(at) = lower.as_js().index_of(NOT_SENSITIVE_MARKER, 0) else {
        return false;
    };
    let units = JsString::from(text);
    let mut has_punctuation = false;
    for index in 0..at {
        let unit = units.as_js().at(index).unwrap_or(0);
        if unit == 0x20 || unit == 0x09 {
            continue;
        }
        if !COMMENT_PUNCTUATION
            .encode_utf16()
            .any(|known| known == unit)
        {
            return false;
        }
        has_punctuation = true;
    }
    has_punctuation
}

/// `isMarkedNotSensitive`: whether a line carries the marker that says it is no leak, or a
/// comment of its own just above it does. A marker at the end of a line marks that line only.
pub fn is_marked_not_sensitive(new_lines: &[PatchLine], index: usize) -> bool {
    let Some(here) = new_lines.get(index) else {
        return false;
    };
    if here.text.to_lowercase().contains(NOT_SENSITIVE_MARKER) {
        return true;
    }
    let Some(above) = index.checked_sub(1).and_then(|above| new_lines.get(above)) else {
        return false;
    };
    above.hunk == here.hunk
        && here.new_line.checked_sub(1) == Some(above.new_line)
        && is_marker_comment(&above.text)
}

/// A path's parts, lower case, without empty ones (`segmentsOf`).
fn segments_of(path: &str) -> Vec<String> {
    path.to_lowercase()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

/// `fileNameOf`: the path's last part, lower case.
pub fn file_name_of_path(path: &str) -> String {
    segments_of(path).pop().unwrap_or_default()
}

/// Folders whose code is a dependency's copy, never the repository's own.
const VENDORED_FOLDERS: &[&str] = &[
    "node_modules",
    "vendor",
    "vendors",
    "third_party",
    "third-party",
    "thirdparty",
    "bower_components",
    "jspm_packages",
    ".yarn",
    "pods",
    "carthage",
    "site-packages",
    ".venv",
    "venv",
];

/// The folders a path's file is in.
fn folders_of(segments: &[String]) -> &[String] {
    segments.split_last().map_or(&[], |(_, folders)| folders)
}

/// `isVendoredPath`: whether the file is a dependency's copy, read for nothing.
pub fn is_vendored_path(path: &str) -> bool {
    folders_of(&segments_of(path))
        .iter()
        .any(|segment| VENDORED_FOLDERS.contains(&segment.as_str()))
}

/// Folders that hold tests, test data and fixtures.
const TEST_FOLDERS: &[&str] = &[
    "test",
    "tests",
    "__tests__",
    "__test__",
    "spec",
    "specs",
    "__specs__",
    "__mocks__",
    "mocks",
    "mock",
    "fixtures",
    "fixture",
    "__fixtures__",
    "testdata",
    "test-data",
    "test_data",
    "e2e",
    "cypress",
    "integration-tests",
    "integration_tests",
];

/// The parts of a file's name that say it is a test or a fixture.
const TEST_NAME_PARTS: &[&str] = &[
    ".test.",
    ".spec.",
    ".stories.",
    ".fixture.",
    ".fixtures.",
    ".mock.",
    ".e2e.",
];

/// Read lower case: login_test.go.
const TEST_NAME_ENDINGS: &[&str] = &[
    "_test.go",
    "_test.py",
    "_spec.rb",
    "_test.rb",
    "_test.exs",
    "_test.dart",
];

/// Read as written, so a class's name ends in its own word: LoginTest.java is a test,
/// Contest.java and Latest.php are not.
const TEST_CLASS_ENDINGS: &[&str] = &[
    "Test.java",
    "Tests.java",
    "IT.java",
    "Test.kt",
    "Tests.kt",
    "Test.cs",
    "Tests.cs",
    "Spec.scala",
    "Test.scala",
    "Test.swift",
    "Tests.swift",
    "Test.php",
];

/// `isTestPath`: whether the file is a test, test data or a fixture - read for its
/// infrastructure only, never for what it writes to telemetry or the columns it adds: a test
/// logs an email on purpose.
pub fn is_test_path(path: &str) -> bool {
    let segments = segments_of(path);
    let name = segments.last().cloned().unwrap_or_default();
    let written_name = path.rsplit('/').next().unwrap_or(path);
    if folders_of(&segments)
        .iter()
        .any(|segment| TEST_FOLDERS.contains(&segment.as_str()))
    {
        return true;
    }
    name == "conftest.py"
        || name == "tests.py"
        || name.starts_with("test_")
        || TEST_NAME_PARTS.iter().any(|part| name.contains(part))
        || TEST_NAME_ENDINGS
            .iter()
            .any(|ending| name.ends_with(ending))
        || TEST_CLASS_ENDINGS
            .iter()
            .any(|ending| written_name.ends_with(ending))
}

/// Folders and names of code that a tool wrote.
const GENERATED_FOLDERS: &[&str] = &["generated", "__generated__", "gen-src", "dist"];

const GENERATED_NAME_PARTS: &[&str] = &[
    ".generated.",
    "_generated.",
    ".gen.",
    ".pb.",
    "_pb2.",
    "_pb2_grpc.",
    ".min.",
    ".bundle.",
];

/// What a tool writes at the top of what it generated.
const GENERATED_HEADERS: &[&str] = &[
    "@generated",
    "do not edit",
    "code generated by",
    "auto-generated",
    "autogenerated",
    "this file was generated",
    "this file is generated",
];

/// `isGeneratedPath`: whether the file is code a tool wrote, read for its infrastructure only -
/// when its folder or name says so, or when the first lines of a patch that starts at its top
/// say so.
pub fn is_generated_path(path: &str, lines: &[PatchLine]) -> bool {
    let segments = segments_of(path);
    let name = segments.last().cloned().unwrap_or_default();
    if folders_of(&segments)
        .iter()
        .any(|segment| GENERATED_FOLDERS.contains(&segment.as_str()))
        || GENERATED_NAME_PARTS.iter().any(|part| name.contains(part))
    {
        return true;
    }
    lines
        .iter()
        .filter(|line| line.kind != PatchLineKind::Removed && line.new_line <= 5)
        .take(5)
        .any(|line| {
            let text = line.text.to_lowercase();
            GENERATED_HEADERS.iter().any(|header| text.contains(header))
        })
}

/// `extensionOf`: a path's extension, lower case, without its dot - "" when it has none.
pub fn extension_of(path: &str) -> String {
    let name = file_name_of_path(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_string(),
        _ => String::new(),
    }
}

/// `indentOf`: the number of white-space characters (spaces and tabs) a line starts with.
pub fn indent_of(text: JsStr<'_>) -> usize {
    text.units()
        .iter()
        .take_while(|unit| **unit == 0x20 || **unit == 0x09)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn added(text: &str, new_line: u64, hunk: usize) -> PatchLine {
        PatchLine {
            kind: PatchLineKind::Added,
            text: text.to_string(),
            new_line,
            hunk,
        }
    }

    #[test]
    fn a_patch_is_read_line_by_line_with_the_number_each_has_after_the_change() {
        let patch = "diff --git\n@@ -1,3 +10,4 @@ fn main\n keep\r\n-gone\n+new\n\\ No newline at end of file\n+more\n@@ not a header\n+skipped\n@@ -20 +30 @@\n+last";
        let lines = read_patch_lines(Some(patch));
        let read: Vec<(PatchLineKind, &str, u64, usize)> = lines
            .iter()
            .map(|line| (line.kind, line.text.as_str(), line.new_line, line.hunk))
            .collect();
        assert_eq!(
            read,
            vec![
                (PatchLineKind::Context, "keep", 10, 0),
                (PatchLineKind::Removed, "gone", 0, 0),
                (PatchLineKind::Added, "new", 11, 0),
                (PatchLineKind::Added, "more", 12, 0),
                (PatchLineKind::Added, "last", 30, 1),
            ]
        );
        assert_eq!(read_new_lines(&lines).len(), 4);
        assert!(read_patch_lines(None).is_empty());
        assert!(read_patch_lines(Some("")).is_empty());
    }

    #[test]
    fn a_line_is_read_only_so_far() {
        let long = format!("@@ -1 +1 @@\n+{}", "é".repeat(1500));
        let lines = read_patch_lines(Some(&long));
        assert_eq!(lines[0].text.chars().count(), 1000);
    }

    #[test]
    fn the_marker_marks_its_own_line_or_the_one_under_its_comment() {
        let lines = vec![
            added("  // oneuptime:not-sensitive", 1, 0),
            added("log(email)", 2, 0),
            added("log(ssn) # OneUptime:Not-Sensitive", 3, 0),
            added("x = 1 // oneuptime:not-sensitive", 4, 0),
            added("log(phone)", 5, 0),
            added("-- oneuptime:not-sensitive", 6, 0),
            added("log(card)", 9, 0),
            added("<!-- oneuptime:not-sensitive -->", 10, 1),
            added("log(dob)", 11, 0),
        ];
        assert!(is_marked_not_sensitive(&lines, 1));
        assert!(is_marked_not_sensitive(&lines, 2));
        // A marker after code marks only its own line.
        assert!(!is_marked_not_sensitive(&lines, 4));
        // Not the line just above: a hunk's gap.
        assert!(!is_marked_not_sensitive(&lines, 6));
        // Not the same hunk.
        assert!(!is_marked_not_sensitive(&lines, 8));
        assert!(!is_marked_not_sensitive(&lines, 99));
    }

    #[test]
    fn vendored_test_and_generated_files_are_told_apart() {
        assert!(is_vendored_path("web/node_modules/pkg/index.js"));
        assert!(!is_vendored_path("node_modules"));
        assert!(!is_vendored_path("src/vendor.ts"));
        assert!(is_test_path("src/__tests__/login.ts"));
        assert!(is_test_path("app/login_test.go"));
        assert!(is_test_path("src/LoginTest.java"));
        assert!(is_test_path("src/login.spec.ts"));
        assert!(is_test_path("tests.py"));
        assert!(is_test_path("pkg/test_login.py"));
        assert!(!is_test_path("src/Contest.java"));
        assert!(!is_test_path("src/Latest.php"));
        assert!(is_generated_path("api/generated/client.ts", &[]));
        assert!(is_generated_path("api/user.pb.go", &[]));
        assert!(is_generated_path(
            "api/client.ts",
            &[added("// Code generated by protoc. DO NOT EDIT.", 1, 0)]
        ));
        assert!(!is_generated_path(
            "api/client.ts",
            &[added("// Code generated by protoc.", 6, 0)]
        ));
    }

    #[test]
    fn extensions_and_indents_are_read_as_node_reads_them() {
        assert_eq!(extension_of("infra/Main.TF"), "tf");
        assert_eq!(extension_of(".env"), "");
        assert_eq!(extension_of("Makefile"), "");
        assert_eq!(file_name_of_path("a/B/"), "b");
        assert_eq!(indent_of(JsString::from(" \t x").as_js()), 3);
    }
}
