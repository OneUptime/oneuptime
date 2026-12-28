//! The sources of the product, for the tests that read them: each file without its tests, its
//! functions and constants, and what it says in quotes.

use std::borrow::Cow;
use std::error::Error;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// The Enterprise crates, which are not in every checkout.
const ENTERPRISE: &str = "../ee/Rust";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Whether this checkout has `place`.
fn is_here(place: &str) -> bool {
    !place.starts_with(ENTERPRISE) || workspace().join(ENTERPRISE).is_dir()
}

/// What is found and not listed, and what is listed and not found.
type Compared<'a, T> = (
    Vec<&'a (String, String, T)>,
    Vec<&'a (&'a str, &'a str, &'a str)>,
);

/// What of `found`, each a file and a name in it, is not `listed`, and what is listed and was not
/// found. Each entry of the list says why it is right.
pub(super) fn compare<'a, T>(
    found: &'a [(String, String, T)],
    listed: &'a [(&'a str, &'a str, &'a str)],
) -> Compared<'a, T> {
    let is_listed = |(place, name, _): &&(String, String, T)| {
        listed.iter().any(|(at, of, _)| at == place && of == name)
    };
    let is_found = |(at, of, _): &&(&str, &str, &str)| {
        found
            .iter()
            .any(|(place, name, _)| at == place && of == name)
    };
    (
        found.iter().filter(|found| !is_listed(found)).collect(),
        listed
            .iter()
            .filter(|listed| is_here(listed.0) && !is_found(listed))
            .collect(),
    )
}

/// The source files below `dir` but those of tests.
fn source_files(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        let of = name.strip_suffix(".rs").unwrap_or(&name);
        if matches!(of, "tests" | "testing") || of.ends_with("_tests") || of.ends_with("_testing") {
            continue;
        }
        if path.is_dir() {
            source_files(&path, files)?;
        } else if name.ends_with(".rs") {
            files.push(path);
        }
    }
    Ok(())
}

/// The source files of every crate without their tests: where each is, and what it says.
pub(super) fn sources() -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let mut sources = Vec::new();
    for top in ["crates", "bins", ENTERPRISE] {
        if !is_here(top) {
            continue;
        }
        for entry in std::fs::read_dir(workspace().join(top))? {
            let name = entry?.file_name();
            sources.extend(sources_of(&format!("{top}/{}", name.to_string_lossy()))?);
        }
    }
    Ok(sources)
}

/// Those of the crate in `folder`.
pub(super) fn sources_of(folder: &str) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let workspace = workspace();
    let src = workspace.join(folder).join("src");
    let mut files = Vec::new();
    if src.is_dir() {
        source_files(&src, &mut files)?;
    }
    let mut sources = Vec::new();
    for file in &files {
        let place = file.strip_prefix(&workspace)?.to_string_lossy();
        let mut source = std::fs::read_to_string(file)?;
        source.truncate(without_tests(&source).len());
        sources.push((place.replace('\\', "/"), source));
    }
    Ok(sources)
}

/// What `source` says before its tests, which end a file.
fn without_tests(source: &str) -> &str {
    const MARK: &str = "#[cfg(test)]\n";
    let tests = source.match_indices(MARK).find(|(at, _)| {
        let mut lines = source[at + MARK.len()..].lines();
        lines
            .find(|line| !line.trim_start().starts_with("#["))
            .is_some_and(|line| line.contains("mod ") && line.ends_with('{'))
    });
    tests.map_or(source, |(at, _)| &source[..at])
}

/// The function or constant that begins on `line`.
fn item_on(line: &str) -> Option<&str> {
    let mut words = line
        .split_whitespace()
        .skip_while(|word| word.starts_with("pub") || *word == "async" || word.ends_with(')'));
    if !matches!(words.next()?, "fn" | "const" | "static") {
        return None;
    }
    words
        .find(|word| !matches!(*word, "fn" | "async"))?
        .split(['(', '<', ':'])
        .next()
}

/// The functions and constants of a source file, each with its code on one line, without what its
/// comments say.
pub(super) fn items_of(source: &str) -> Vec<(&str, String)> {
    let mut items: Vec<(&str, String)> = Vec::new();
    for line in source.lines() {
        if let Some(name) = item_on(line) {
            items.push((name, String::new()));
        }
        if let Some((_, code)) = items.last_mut() {
            let line = line.split("// ").next().unwrap_or_default();
            code.push_str(line.replace("\\\"", "\"").trim());
            code.push(' ');
        }
    }
    items
}

/// The line of `source` that the byte `at` is on.
pub(super) fn line_of(source: &str, at: usize) -> usize {
    source[..at].matches('\n').count() + 1
}

/// Each text in quotes of `source`, with the place of its quotes.
pub(super) fn literals(source: &str) -> Vec<(Range<usize>, Cow<'_, str>)> {
    let mut literals = Vec::new();
    let mut at = 0;
    while let Some(next) = source[at..].find('"') {
        let (code, rest) = source[at..].split_at(next);
        at += next + 1;
        let rest = &rest[1..];
        // The quote stands in a comment that has not ended.
        let comment = [("//", "\n"), ("/*", "*/")]
            .into_iter()
            .find(|(open, end)| {
                code.rfind(open)
                    .is_some_and(|open| !code[open..].contains(end))
            });
        if let Some((_, end)) = comment {
            at += rest.find(end).map_or(rest.len(), |ends| ends + end.len());
            continue;
        }
        // It is the character '"'.
        if code.ends_with(['\'', '\\']) && rest.starts_with('\'') {
            at += 1;
            continue;
        }
        let before = code.trim_end_matches('#');
        let is_raw = before.ends_with('r');
        let end = if is_raw {
            rest.find(&format!("\"{}", &code[before.len()..]))
        } else {
            rest.match_indices('"').map(|(end, _)| end).find(|end| {
                let text = &rest[..*end];
                (text.len() - text.trim_end_matches('\\').len()).is_multiple_of(2)
            })
        };
        let text = &rest[..end.unwrap_or(rest.len())];
        let said = if is_raw || !text.contains('\\') {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(unescaped(text))
        };
        let opening = at - 1;
        at += (text.len() + 1).min(rest.len());
        literals.push((opening..at, said));
    }
    literals
}

/// What a text says that is written with backslashes: `\"`, `\\`, `\n` and the end of a line are
/// read, any other keeps its letter.
fn unescaped(text: &str) -> String {
    let mut parts = text.split('\\');
    let mut said = parts.next().unwrap_or_default().to_string();
    while let Some(part) = parts.next() {
        if part.is_empty() {
            said.push('\\');
            said.push_str(parts.next().unwrap_or_default());
        } else if let Some(line) = part.strip_prefix('n') {
            said.push('\n');
            said.push_str(line);
        } else if part.starts_with('\n') {
            said.push_str(part.trim_start());
        } else {
            said.push_str(part);
        }
    }
    said
}

#[test]
fn a_file_is_read_without_its_tests() {
    let code = "fn a() {}\n#[cfg(test)]\nfn for_tests() {}\n#[cfg(test)]\nmod cases;\nfn b() {}\n";
    assert_eq!(without_tests(code), code);
    for tests in [
        "#[cfg(test)]\nmod tests {\n}\n",
        "#[cfg(test)]\n#[expect(clippy::unwrap_used, reason = \"a test\")]\nmod tests {\n}\n",
        "#[cfg(test)]\npub(crate) mod more {\n}\n#[cfg(test)]\nmod tests {\n}\n",
    ] {
        assert_eq!(without_tests(&format!("{code}{tests}")), code);
    }
}

#[test]
fn each_text_in_quotes_is_read_with_its_line() {
    let source = r####"
        // A "word" in a comment, that isn't one.
        const PLAIN: &str = "SELECT 1"; // "nor" this
        const EMPTY: [&str; 2] = ["", ""];
        const ESCAPED: &str = "SELECT \"_id\" \
            FROM \"User\"\nWHERE \"name\" = '\\'";
        /* A "block" of
           "them" */
        const RAW: &str = r#"SELECT "_id"
            FROM "User" WHERE "name" ~ '\d'"#;
        fn more<'a>(text: &'a str) -> [bool; 4] {
            [text.contains('"'), text.contains('\"'), text == r"\", text == r##"a "# b"##]
        }
        const BYTES: &[u8] = b"it's";
    "####;
    let found: Vec<(usize, String)> = literals(source)
        .into_iter()
        .map(|(at, text)| (line_of(source, at.start), text.into_owned()))
        .collect();
    let expected = [
        (3, "SELECT 1"),
        (4, ""),
        (4, ""),
        (5, "SELECT \"_id\" FROM \"User\"\nWHERE \"name\" = '\\'"),
        (
            9,
            "SELECT \"_id\"\n            FROM \"User\" WHERE \"name\" ~ '\\d'",
        ),
        (12, "\\"),
        (12, "a \"# b"),
        (14, "it's"),
    ];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for ((line, text), expected) in found.iter().zip(expected) {
        assert_eq!((*line, text.as_str()), expected);
    }
}
