//! A secret that may be given as a file (`VAPID_PRIVATE_KEY_FILE`) is read through `EnvSource`,
//! which reads the file. `std::env::var` finds nothing where it is given so, and what asks it
//! takes the secret for not set (#17304).

use std::error::Error;
use std::path::{Path, PathBuf};

use ou_config::EnvSource;

/// Whether what is called `name` holds nothing but tests.
fn is_of_tests(name: &str) -> bool {
    matches!(name, "tests" | "tests.rs") || name.ends_with("_tests.rs")
}

/// The Rust files under `folder` that are no tests.
fn production_files(folder: PathBuf) -> Result<Vec<PathBuf>, std::io::Error> {
    let mut files = Vec::new();
    let mut folders = vec![folder];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let path = entry.path();
            if is_of_tests(&entry.file_name().to_string_lossy()) {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    Ok(files)
}

/// The first of these secrets that the code of `text` reads from the environment itself, and the
/// line it does so in.
fn read_past_its_file(text: &str) -> Option<(usize, &'static str)> {
    // A file ends with its tests, and what a comment says is not code.
    let code = text.split("#[cfg(test)]\nmod tests {").next()?;
    let lines = code.lines().map(|line| line.split("//").next());
    let code = lines.collect::<Option<Vec<&str>>>()?.join("\n");
    ["env::var(", "env::var_os("].iter().find_map(|read| {
        code.match_indices(read).find_map(|(at, _)| {
            let (before, asked) = code.split_at(at + read.len());
            let asked = asked.split([')', ',']).next()?;
            // As a string, or as a constant of the same name.
            let name = asked.rsplit("::").next()?.trim().trim_matches('"');
            let secrets = EnvSource::SECRETS_READ_FROM_FILES;
            let secret = secrets.iter().find(|secret| **secret == name)?;
            Some((before.matches('\n').count() + 1, *secret))
        })
    })
}

#[test]
fn no_secret_that_may_be_a_file_is_read_from_the_environment_itself() -> Result<(), Box<dyn Error>>
{
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    for top in ["crates", "bins", "../ee/Rust"] {
        let top = workspace.join(top);
        // The Enterprise workspace is not in every copy of the source.
        if !top.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(top)? {
            let entry = entry?;
            let src = entry.path().join("src");
            if entry.file_name() == "ou-testkit" || !src.is_dir() {
                continue;
            }
            for file in production_files(src)? {
                if let Some((line, secret)) = read_past_its_file(&std::fs::read_to_string(&file)?) {
                    let place = file.strip_prefix(&workspace)?.display();
                    found.push(format!("{place}:{line} reads {secret}"));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "{found:?}: read it from ou_config::EnvSource, which also reads the file it may be in."
    );
    Ok(())
}

#[test]
fn a_secret_read_past_its_file_is_found() {
    for (code, found) in [
        (
            r#"let key = std::env::var("VAPID_PRIVATE_KEY").ok();"#,
            Some((1, "VAPID_PRIVATE_KEY")),
        ),
        (
            "a();\nb(env::var_os(\n    \"VALKEY_PASSWORD\",\n));\n",
            Some((2, "VALKEY_PASSWORD")),
        ),
        (
            "std::env::var(settings::DATABASE_PASSWORD)",
            Some((1, "DATABASE_PASSWORD")),
        ),
        (r#"env.get("VAPID_PRIVATE_KEY")"#, None),
        (r#"std::env::var("VAPID_PUBLIC_KEY")"#, None),
        (r#"std::env::var("VAPID_PRIVATE_KEY_FILE")"#, None),
        (r#"// std::env::var("VAPID_PRIVATE_KEY")"#, None),
        (
            "#[cfg(test)]\nmod tests {\n    env::var(\"VAPID_PRIVATE_KEY\")\n",
            None,
        ),
    ] {
        assert_eq!(read_past_its_file(code), found, "{code}");
    }
}
