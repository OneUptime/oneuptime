//! What the server says to a reader in their own language is in the language files
//! (`rust/locales`), and worded in each of them. `npm run i18n:server-check` holds the sentences
//! of the email templates to the same files.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use ou_i18n::{find_placeholders, DEFAULT_LANGUAGE, SUPPORTED_LOCALES};
use serde::de::DeserializeOwned;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The workspace of the server's crates.
fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn locale_file<T: DeserializeOwned>(name: &str) -> TestResult<T> {
    let file = workspace().join(format!("locales/{name}.json"));
    Ok(serde_json::from_str(&fs::read_to_string(file)?)?)
}

/// The names of the values that `sentence` has places for.
fn places(sentence: &str) -> BTreeSet<&str> {
    let found = find_placeholders(sentence).into_iter();
    found.map(|(_, name, _)| name).collect()
}

/// Whether `sentence` has words beside the places for its values.
fn has_words(sentence: &str) -> bool {
    let mut words = sentence.to_owned();
    for (start, _, end) in find_placeholders(sentence).into_iter().rev() {
        words.replace_range(start..end, "");
    }
    words.chars().any(char::is_alphabetic)
}

#[test]
fn every_sentence_is_worded_in_every_language() -> TestResult {
    let english: BTreeMap<String, String> = locale_file(DEFAULT_LANGUAGE)?;
    let same: BTreeMap<String, BTreeSet<String>> = locale_file("SameAsEnglish")?;
    let mut wrong = Vec::new();
    for &language in SUPPORTED_LOCALES {
        if language == DEFAULT_LANGUAGE {
            continue;
        }
        let worded: BTreeMap<String, String> = locale_file(language)?;
        if worded.keys().ne(english.keys()) {
            wrong.push(format!("{language} has other sentences than English"));
        }
        for (key, says) in &english {
            let wording = worded.get(key).map_or("", String::as_str);
            let is_the_same = same.get(language).is_some_and(|same| same.contains(key));
            if (wording == says) != is_the_same && (is_the_same || has_words(says)) {
                wrong.push(format!("{language}: {key:?} is {wording:?}"));
            }
            if places(wording) != places(says) {
                wrong.push(format!(
                    "{language}: {wording:?} has other values than {says:?}"
                ));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

/// What code gives the translator to look up.
#[derive(Debug, PartialEq, Eq)]
enum LookedUp {
    /// A sentence written where it is looked up.
    Sentence(String),
    /// A constant that holds one.
    Constant(String),
}

/// The string literal `code` starts with, and the code after it.
fn literal(code: &str) -> Option<(String, &str)> {
    let mut text = String::new();
    let mut rest = code.strip_prefix('"')?;
    loop {
        let at = rest.find(['"', '\\'])?;
        text.push_str(rest.get(..at)?);
        let escaped = rest.get(at..)?.strip_prefix('\\');
        let Some(escaped) = escaped else {
            return Some((text, rest.get(at + 1..)?));
        };
        rest = escaped.get(1..)?;
        match escaped.chars().next()? {
            // The sentence goes on in the next line.
            '\n' => rest = rest.trim_start(),
            'n' => text.push('\n'),
            'u' => {
                let (code_point, after) = rest.strip_prefix('{')?.split_once('}')?;
                text.push(char::from_u32(u32::from_str_radix(code_point, 16).ok()?)?);
                rest = after;
            }
            mark => text.push(mark),
        }
    }
}

/// The name of the constant `code` starts with, and the code after it.
fn constant(code: &str) -> Option<(String, &str)> {
    let code = code.trim_start_matches('&');
    let is_in_a_path = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == ':';
    let end = code.find(|c: char| !is_in_a_path(c))?;
    let (path, rest) = code.split_at(end);
    let name = path.rsplit("::").next()?;
    let is_a_constant = name.len() > 1 && name.chars().all(|c| !c.is_ascii_lowercase());
    (is_a_constant && rest.trim_start().starts_with([',', ')'])).then(|| (name.to_owned(), rest))
}

fn argument(code: &str) -> Option<(LookedUp, &str)> {
    let code = code.trim_start();
    literal(code)
        .map(|(text, rest)| (LookedUp::Sentence(text), rest))
        .or_else(|| constant(code).map(|(name, rest)| (LookedUp::Constant(name), rest)))
}

/// What `code` looks up under a name or a text it writes. What it puts together, or is given, is
/// held by the tests of what it says.
fn looked_up(code: &str) -> Vec<LookedUp> {
    let mut found = Vec::new();
    for method in ["translate_text(", "translate_template(", "has_translation("] {
        found.extend(
            code.split(method)
                .skip(1)
                .filter_map(|given| Some(argument(given)?.0)),
        );
    }
    // A sentence for one and a sentence for any other count: the second names both.
    found.extend(code.split("translate_plural(").skip(1).filter_map(|given| {
        let (_, rest) = argument(given)?;
        Some(argument(rest.trim_start().strip_prefix(',')?)?.0)
    }));
    found
}

/// `text` without the tests at its end.
fn without_tests(text: &str) -> &str {
    let tests = text
        .match_indices("\n#[cfg(test)]\nmod ")
        .find(|(at, mark)| {
            let named = text.get(at + mark.len()..).unwrap_or_default();
            named.lines().next().is_some_and(|line| line.ends_with('{'))
        });
    tests.map_or(text, |(at, _)| text.get(..at).unwrap_or(text))
}

/// The files with the code of the server's crates, without those of tests.
fn sources(folder: &Path, files: &mut Vec<PathBuf>) -> TestResult {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            if !matches!(name.as_ref(), "tests" | "target" | "fixtures") {
                sources(&path, files)?;
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            files.push(path);
        }
    }
    Ok(())
}

/// The constants of `code` that hold a text, by their names.
fn constants(code: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for kind in ["const ", "static "] {
        found.extend(code.match_indices(kind).filter_map(|(at, _)| {
            let (name, rest) = code.get(at + kind.len()..)?.split_once(':')?;
            let (of_type, value) = rest.split_once('=')?;
            let is_text = matches!(of_type.trim(), "&str" | "&'static str");
            let (text, _) = is_text.then(|| literal(value.trim_start()))??;
            Some((name.to_owned(), text))
        }));
    }
    found
}

#[test]
fn every_sentence_the_server_looks_up_is_in_its_language_files() -> TestResult {
    let english: BTreeMap<String, String> = locale_file(DEFAULT_LANGUAGE)?;
    let mut files = Vec::new();
    for top in ["crates", "bins", "../ee/Rust"] {
        let top = workspace().join(top);
        // The Enterprise crates are not in every checkout.
        if top.is_dir() {
            sources(&top, &mut files)?;
        }
    }
    let mut texts: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    let mut lookups = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let text = fs::read_to_string(file)?;
        let code = without_tests(&text);
        for (name, text) in constants(code) {
            texts.entry(name).or_default().push((index, text));
        }
        lookups.extend(looked_up(code).into_iter().map(|found| (index, found)));
    }

    let mut missing = Vec::new();
    for (index, lookup) in &lookups {
        let file = files.get(*index).ok_or("no file")?;
        let sentences: Vec<&String> = match lookup {
            LookedUp::Sentence(sentence) => vec![sentence],
            LookedUp::Constant(name) => {
                let all = texts.get(name).map_or(&[][..], Vec::as_slice);
                let own: Vec<&String> = all
                    .iter()
                    .filter(|(of, _)| of == index)
                    .map(|(_, text)| text)
                    .collect();
                if own.is_empty() {
                    all.iter().map(|(_, text)| text).collect()
                } else {
                    own
                }
            }
        };
        // One of the constants with that name is the one it looks up.
        if !sentences
            .iter()
            .any(|sentence| english.contains_key(*sentence))
        {
            missing.push(format!("{}: {lookup:?}", file.display()));
        }
    }
    assert!(lookups.len() > 150, "found {} look-ups", lookups.len());
    assert!(
        missing.is_empty(),
        "add to rust/locales/en.json, run `npm run i18n:server-sync` and word it in every language: \
         {missing:#?}"
    );
    Ok(())
}

#[test]
fn a_look_up_is_read_however_it_is_written() {
    let sentence = |text: &str| LookedUp::Sentence(text.to_owned());
    let constant = |name: &str| LookedUp::Constant(name.to_owned());
    for (code, found) in [
        (r#"words.translate_text("Yes")"#, vec![sentence("Yes")]),
        (
            "words.translate_template(\n    \"Say \\\"{{word}}\\\" \\\n     again\\u{2026}\", &all)",
            vec![sentence("Say \"{{word}}\" again\u{2026}")],
        ),
        (
            r#"words.translate_plural("{{count}} day", "{{count}} days", n, &[])"#,
            vec![sentence("{{count}} days")],
        ),
        (
            "t.translate_plural(ONE_DAY, MORE_DAYS, n, &[])",
            vec![constant("MORE_DAYS")],
        ),
        ("t.translate_text(super::words::NO_ONE)", vec![constant("NO_ONE")]),
        ("t.has_translation(&TITLE) || known", vec![constant("TITLE")]),
        ("t.translate_text(label), t.translate_text(&format!(\"a\"))", vec![]),
        ("fn translate_text(&self, english: &str) -> String", vec![]),
    ] {
        assert_eq!(looked_up(code), found, "{code}");
    }
    assert_eq!(
        constants(
            "const A: &str = \"x\";\nstatic B_2: &'static str =\n    \"y\";\nconst C: u8 = 1;"
        ),
        [("A", "x"), ("B_2", "y")].map(|(name, text)| (name.to_owned(), text.to_owned()))
    );
    let file = "#[cfg(test)]\nmod tests;\nfn a() {}\n#[cfg(test)]\nmod more {\n}";
    assert_eq!(without_tests(file), "#[cfg(test)]\nmod tests;\nfn a() {}");
}
