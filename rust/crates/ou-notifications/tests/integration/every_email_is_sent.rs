//! Every email that has a template is sent by code that runs (#17107). One that nothing sends is
//! an email somebody waits for: send it, or take the template out with the setting and the
//! documentation that promise it.

use std::error::Error;
use std::path::{Path, PathBuf};

use ou_notifications::email_templates::TEMPLATE_SOURCES;

/// The Rust files under `dir` that hold more than tests.
fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if matches!(name.as_ref(), "tests" | "tests.rs") || name.ends_with("_tests.rs") {
            continue;
        }
        if path.is_dir() {
            rust_files(&path, found)?;
        } else if name.ends_with(".rs") {
            found.push(path);
        }
    }
    Ok(())
}

/// What `text` does: without its comments and imports, and without the tests a file ends with.
fn code_of(text: &str) -> String {
    let mut code = String::with_capacity(text.len());
    let (mut before, mut is_import) = ("", false);
    for line in text.lines() {
        if before.trim() == "#[cfg(test)]" && line.contains("mod ") && line.ends_with('{') {
            break;
        }
        before = line;
        let said = line.split("//").next().unwrap_or_default();
        let starts = said.trim_start();
        is_import |=
            starts.starts_with("use ") || (starts.starts_with("pub") && starts.contains(" use "));
        if is_import {
            is_import = !said.trim_end().ends_with(';');
            continue;
        }
        code.push_str(said);
        code.push('\n');
    }
    code
}

/// The name of the public function that `at` of `code` is in. No warning says that nobody calls
/// one of those, as it does for any other function.
fn public_function_at(code: &str, at: usize) -> Option<&str> {
    let mut within = None;
    for line in code[..at].lines() {
        let starts = line.trim_start();
        let indent = line.len() - starts.len();
        let before_name = starts.split_once("fn ").filter(|(words, _)| {
            let known = ["pub", "async", "const", "unsafe", "extern"];
            let is_known = |word: &str| known.contains(&word) || word.starts_with("pub(");
            words.is_empty() || (words.ends_with(' ') && words.split_whitespace().all(is_known))
        });
        if let Some((words, rest)) = before_name {
            let name = rest
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next();
            within = Some((indent, name.filter(|_| words.starts_with("pub "))));
        } else if starts.starts_with('}') && within.is_some_and(|(of, _)| of == indent) {
            within = None;
        }
    }
    within.and_then(|(_, name)| name)
}

/// Whether `code` holds the name `function` elsewhere than where that function is written.
fn names(code: &str, function: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(function).any(|(at, _)| {
        let (before, after) = (&code[..at], &code[at + function.len()..]);
        !before.ends_with(is_word) && !after.starts_with(is_word) && !before.ends_with("fn ")
    })
}

/// Every template's name, without `.hbs`, in code that runs: `Acknowledge{kind}` where the name
/// is put together.
fn sent_by(code: &[String]) -> Vec<&str> {
    let mut sent = Vec::new();
    for file in code {
        for (at, _) in file.match_indices(".hbs\"") {
            let name = file[..at].rsplit('"').next().unwrap_or_default();
            let caller = public_function_at(file, at);
            if caller.is_none_or(|function| code.iter().any(|file| names(file, function))) {
                sent.push(name);
            }
        }
    }
    sent
}

/// Whether `named` is the template `template`, or puts a name together that may be it. One that
/// begins with what is put in may be any, and so says nothing.
fn is_name_of(named: &str, template: &str) -> bool {
    let Some((start, rest)) = named.split_once('{') else {
        return named == template;
    };
    let end = rest.rsplit_once('}').map_or("", |(_, end)| end);
    !start.is_empty() && template.starts_with(start) && template.ends_with(end)
}

#[test]
fn every_email_is_sent_by_code_that_runs() -> Result<(), Box<dyn Error>> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    // The Enterprise crates send some of them, and are not in every checkout.
    if !repository.join("ee/Rust").is_dir() {
        return Ok(());
    }
    let mut files = Vec::new();
    for crates in ["rust/crates", "ee/Rust"] {
        for entry in std::fs::read_dir(repository.join(crates))? {
            let src = entry?.path().join("src");
            if src.is_dir() {
                rust_files(&src, &mut files)?;
            }
        }
    }
    // The templates' own list sends nothing.
    files.retain(|file| !file.ends_with("ou-notifications/src/email_templates.rs"));
    let mut code = Vec::with_capacity(files.len());
    for file in files {
        code.push(code_of(&std::fs::read_to_string(file)?));
    }
    let sent = sent_by(&code);
    let of_nobody: Vec<&str> = TEMPLATE_SOURCES
        .iter()
        .map(|(file, _)| file.trim_end_matches(".hbs"))
        .filter(|template| !sent.iter().any(|named| is_name_of(named, template)))
        .collect();
    assert!(
        of_nobody.is_empty(),
        "nothing sends the emails {of_nobody:?}: send them, or take their templates out with the settings and the documentation that promise them"
    );
    Ok(())
}

#[test]
fn a_template_that_nothing_sends_is_found() {
    let private = "async fn a() {\n    send(\"Ready.hbs\").await;\n}\n";
    let public = "impl Mailer {\n    pub async fn ready(&self) {\n        self.send(\"Ready.hbs\");\n    }\n}\n";
    for (files, is_sent) in [
        (vec![private], true),
        (vec!["// \"Ready.hbs\"\nfn a() {}\n"], false),
        (
            vec!["#[cfg(test)]\nmod tests {\n    fn a() {\n        send(\"Ready.hbs\");\n"],
            false,
        ),
        // A public function counts when code names it, which an import alone does not.
        (vec![public], false),
        (
            vec![
                public,
                "use mail::{\n    ready,\n    Mailer,\n};\n// ready\nfn already() {}\n",
            ],
            false,
        ),
        (
            vec![
                public,
                "fn b(mailer: &Mailer) {\n    mailer.ready().await;\n}\n",
            ],
            true,
        ),
        (
            vec!["pub fn a() {\n}\n\nconst READY: &str = \"Ready.hbs\";\n"],
            true,
        ),
        // A name that is put together.
        (
            vec!["fn a() {\n    send(format!(\"Re{end}.hbs\"));\n}\n"],
            true,
        ),
        (
            vec!["fn a() {\n    send(format!(\"Un{end}.hbs\"));\n}\n"],
            false,
        ),
        (
            vec!["fn a() {\n    send(format!(\"{any}.hbs\"));\n}\n"],
            false,
        ),
    ] {
        let code: Vec<String> = files.iter().map(|file| code_of(file)).collect();
        let sent = sent_by(&code);
        assert_eq!(
            sent.iter().any(|named| is_name_of(named, "Ready")),
            is_sent,
            "{files:?}"
        );
    }
}
