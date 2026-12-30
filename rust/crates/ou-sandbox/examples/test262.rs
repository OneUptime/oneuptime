//! Runs test262, the tests of the JavaScript standard, as scripts in the sandbox, and compares the
//! ones that fail with the list beside this file.
//!
//! `cargo run -p ou-sandbox --example test262 -- FOLDER [--write]`
//!
//! It ends with 1 when a test fails that is not on the list, or when one on the list passes: that
//! one comes off, so that the passes only ever go up. `--write` makes the list anew.
//!
//! A script is the body of an async function, so tests of modules are not for it, and each runs once,
//! not again in strict mode.

use ou_sandbox::{SandboxOptions, SandboxRunner};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const FOLDERS: [&str; 4] = ["annexB", "built-ins", "intl402", "language"];
const LIST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/test262.txt");
/// What the first lines of the list say.
const HEAD: &str = "\
# The tests of test262 that fail in the sandbox. It only gets shorter; `--write` of the program beside it writes it.
# Many of them test the scope of a whole program, and `eval` in it, which the body of a function does not have, and
# errors that nobody waits for, which end a script.
";
/// What scripts do not have on purpose, or what is not JavaScript yet, by its name in test262.
const NOT_HERE: [&str; 17] = [
    "Atomics",
    "Atomics.pause",
    "Atomics.waitAsync",
    "SharedArrayBuffer",
    "ShadowRealm",
    "Temporal",
    "await-dictionary",
    "cross-realm",
    "decorators",
    "dynamic-import",
    "immutable-arraybuffer",
    "import-attributes",
    "import-bytes",
    "import-defer",
    "import-text",
    "source-phase-imports",
    "tail-call-optimization",
];
/// Has an asynchronous test say when it is done.
const WHEN_DONE: &str = "var $done; const $ended = new Promise(r => { $done = r; }); \
                         function $DONE(e) { $done(e === undefined ? e : { e }); }\n";
const WAIT_UNTIL_DONE: &str = "\n;{ const $e = await $ended; if ($e) throw $e.e; }";

/// A test's own words about itself, between `/*---` and `---*/`.
struct Front {
    flags: Vec<String>,
    features: Vec<String>,
    includes: Vec<String>,
    /// It has to fail, and whether already while it is parsed.
    fails: Option<bool>,
}

impl Front {
    fn of(source: &str) -> Self {
        let text = source
            .split_once("/*---")
            .and_then(|(_, rest)| rest.split_once("---*/"))
            .map_or_else(String::new, |(front, _)| {
                front.replace("\r\n", "\n").replace('\r', "\n")
            });
        let list = |name: &str| -> Vec<String> {
            let mut lines = text.lines().skip_while(|line| !line.starts_with(name));
            let Some(rest) = lines.next().and_then(|line| line.strip_prefix(name)) else {
                return Vec::new();
            };
            let items: Vec<&str> = match rest.trim().strip_prefix('[') {
                Some(items) => items.trim_end_matches(']').split(',').collect(),
                None => lines
                    .map_while(|line| line.trim().strip_prefix("- "))
                    .collect(),
            };
            let items = items.into_iter().map(str::trim);
            items
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        };
        Self {
            flags: list("flags:"),
            features: list("features:"),
            includes: list("includes:"),
            fails: text
                .contains("\nnegative:")
                .then(|| text.contains("phase: parse")),
        }
    }

    fn is(&self, flag: &str) -> bool {
        self.flags.iter().any(|given| given == flag)
    }
}

fn tests_below(folder: &Path, tests: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            tests_below(&path, tests)?;
        } else if path.extension().is_some_and(|end| end == "js")
            && !path.to_string_lossy().contains("_FIXTURE")
        {
            tests.push(path);
        }
    }
    Ok(())
}

/// The script that runs a test, or none if a script cannot.
fn script_of(source: &str, front: &Front, harness: &HashMap<String, String>) -> Option<String> {
    let is_here = |feature: &String| !NOT_HERE.contains(&feature.as_str());
    let needs_a_host = source.contains("$262") || source.contains("$DETACHBUFFER");
    if front.is("module") || front.is("raw") || needs_a_host || !front.features.iter().all(is_here)
    {
        return None;
    }
    let mut script = String::new();
    if front.is("onlyStrict") {
        script.push_str("\"use strict\";\n");
    }
    if front.fails != Some(true) {
        let mut included = BTreeSet::new();
        let always = ["assert.js".to_string(), "sta.js".to_string()];
        for name in always.iter().chain(&front.includes) {
            if included.insert(name) {
                script.push_str(harness.get(name)?);
                script.push('\n');
            }
        }
        if front.is("async") {
            script.push_str(WHEN_DONE);
        }
    }
    script.push_str(source);
    if front.is("async") {
        script.push_str(WAIT_UNTIL_DONE);
    }
    Some(script)
}

/// Whether an error says where in the script it is, as those do that keep it from being parsed.
fn is_of_parsing(error: &str) -> bool {
    error.ends_with(')') && error.contains(" (line ") && error.contains(", column ")
}

/// Why a test fails, if it does.
async fn failure_of(script: &str, front: &Front) -> Option<String> {
    let options = SandboxOptions {
        script_timeout_ms: 60_000,
        fuel_limit: 1_000_000_000,
        ..SandboxOptions::default()
    };
    let error = SandboxRunner::new()
        .run_code(script, options.without_http())
        .await
        .script_error;
    match (front.fails, error) {
        (None, error) => error,
        (Some(_), None) => Some("it should fail".to_string()),
        (Some(while_parsing), Some(error)) => {
            (is_of_parsing(&error) != while_parsing).then_some(error)
        }
    }
}

/// Runs all tests, some at a time. Gives how many ran, and those that failed with their reasons.
fn run(root: &Path, tests: Vec<PathBuf>) -> Result<(usize, BTreeMap<String, String>)> {
    let mut harness = HashMap::new();
    for entry in std::fs::read_dir(root.join("harness"))? {
        let path = entry?.path();
        if let (Some(name), true) = (path.file_name(), path.is_file()) {
            harness.insert(
                name.to_string_lossy().into_owned(),
                std::fs::read_to_string(&path)?,
            );
        }
    }
    let shared = Arc::new((
        harness,
        tests,
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        Mutex::new(BTreeMap::new()),
    ));
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let root = root.join("test");
    let workers: Vec<_> = (0..threads)
        .map(|_| {
            let (shared, root) = (Arc::clone(&shared), root.clone());
            std::thread::spawn(move || -> Result<()> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()?;
                let (harness, tests, next, ran, failed) = &*shared;
                while let Some(path) = tests.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let source = String::from_utf8_lossy(&std::fs::read(path)?).into_owned();
                    let front = Front::of(&source);
                    let Some(script) = script_of(&source, &front, harness) else {
                        continue;
                    };
                    ran.fetch_add(1, Ordering::Relaxed);
                    if let Some(reason) = runtime.block_on(failure_of(&script, &front)) {
                        let name = path.strip_prefix(&root)?.to_string_lossy().into_owned();
                        let mut failed = failed.lock().map_err(|_| "another thread panicked")?;
                        failed.insert(name, reason);
                    }
                }
                Ok(())
            })
        })
        .collect();
    for worker in workers {
        worker.join().map_err(|_| "a thread panicked")??;
    }
    let (_, _, _, ran, failed) = &*shared;
    let failed = std::mem::take(&mut *failed.lock().map_err(|_| "a thread panicked")?);
    Ok((ran.load(Ordering::Relaxed), failed))
}

fn main() -> Result<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (options, folders): (Vec<_>, Vec<_>) = args.iter().partition(|arg| arg.starts_with("--"));
    let [root] = folders.as_slice() else {
        return Err("give the folder that test262 is in".into());
    };
    let root = Path::new(root);
    let mut tests = Vec::new();
    for folder in FOLDERS {
        tests_below(&root.join("test").join(folder), &mut tests)?;
    }
    tests.sort();
    let (ran, failed) = run(root, tests)?;
    println!("{} of {ran} tests pass", ran - failed.len());

    if options.iter().any(|option| *option == "--write") {
        let names = failed.keys().map(|name| format!("{name}\n"));
        std::fs::write(LIST, HEAD.to_string() + &names.collect::<String>())?;
        return Ok(ExitCode::SUCCESS);
    }
    let list = std::fs::read_to_string(LIST)?;
    let known: BTreeSet<&str> = list.lines().filter(|line| !line.starts_with('#')).collect();
    let mut is_as_listed = true;
    for (name, reason) in &failed {
        if !known.contains(name.as_str()) {
            is_as_listed = false;
            println!("fails now: {name}: {reason}");
        }
    }
    for name in known {
        if !failed.contains_key(name) {
            is_as_listed = false;
            println!("passes now, take it off the list: {name}");
        }
    }
    Ok(if is_as_listed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
