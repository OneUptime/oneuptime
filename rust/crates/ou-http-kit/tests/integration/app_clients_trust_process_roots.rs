//! Every HTTPS client the app's crates make trusts this process's roots
//! (#14233). reqwest's own roots alone would leave out the certificates of the
//! file `NODE_EXTRA_CA_CERTS` names, which every client of Node's app trusted:
//! a webhook, a mail API, an internal identity provider or ACME server, or
//! anything behind a proxy that inspects TLS, would be refused. So a client
//! made with `Client::builder()` is the argument of `trusting_process_roots`
//! (or of `trusting_only`, given roots of its own to trust in their place),
//! or turns reqwest's roots off at once to trust only the ones it adds, or is
//! given at once a TLS config of its own (`use_preconfigured_tls`, as with
//! `node_tls_config`, which trusts this process's roots), unless its TLS is
//! set up apart, and is made no other way.

use std::error::Error;
use std::path::{Path, PathBuf};

/// The crates whose clients are not the app's. Every other crate of the
/// workspace is the app's, a new one included.
const NOT_THE_APPS: [&str; 5] = [
    // The agent's, the CLI's and the probe's: outside #14233.
    "ou-agent",
    "ou-cli",
    "ou-probe",
    // The Runner's: its clients trust the roots the Runner is given.
    "ou-runbook",
    // Test fixtures.
    "ou-testkit",
];

/// Where a client is made whose TLS is set up apart, trusting this process's
/// roots unless told to trust others: a pinned request's (`send_pinned`) and
/// ClickHouse's (`tls::with_tls`).
const SET_UP_APART: [&str; 2] = [
    "crates/ou-http-kit/src/client.rs",
    "crates/ou-db-ch/src/client.rs",
];

/// What makes a client other than `Client::builder()`: none of these can be
/// given roots of their own.
const UNTRUSTING: [&str; 4] = [
    "Client::new()",
    "Client::default()",
    "ClientBuilder::new()",
    "reqwest::get(",
];

/// Adds the Rust files under `dir` to `found`.
pub(crate) fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            rust_files(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
    Ok(())
}

/// Where `what` starts in `code` as a name of its own, not the end of a
/// longer one (`LLMClient::new()` is not `Client::new()`).
fn places_of(code: &str, what: &str) -> Vec<usize> {
    code.match_indices(what)
        .map(|(at, _)| at)
        .filter(|&at| {
            !code[..at]
                .chars()
                .next_back()
                .is_some_and(|before| before.is_alphanumeric() || before == '_')
        })
        .collect()
}

/// `text` without what its raw strings hold, the examples of a page for one,
/// and every other line where it was.
fn without_raw_strings(text: &str) -> String {
    let mut code = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, opened)) = rest.split_once("r#\"") {
        let Some((held, after)) = opened.split_once("\"#") else {
            break;
        };
        code.push_str(before);
        code.extend(held.chars().filter(|&held| held == '\n'));
        rest = after;
    }
    code + rest
}

/// The lines of `text`, the file at `place`, that make a client trusting
/// reqwest's roots alone.
fn untrusting_clients(place: &str, text: &str) -> Vec<String> {
    // What a comment says is not code.
    let code = without_raw_strings(text)
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    let mut found: Vec<usize> = places_of(&code, "Client::builder()")
        .into_iter()
        .filter(|&at| {
            let before = code[..at].trim_end_matches("reqwest::").trim_end();
            let wrapped = ["trusting_process_roots(", "trusting_only("]
                .iter()
                .any(|wrap| before.ends_with(wrap));
            // Its own roots alone: reqwest's are turned off at once, or a TLS
            // config of its own is given at once, so reqwest's are never used.
            let after = code[at + "Client::builder()".len()..].trim_start();
            let own_roots = [".tls_built_in_root_certs(false)", ".use_preconfigured_tls("]
                .iter()
                .any(|own| after.starts_with(own));
            !wrapped && !own_roots && !SET_UP_APART.contains(&place)
        })
        .collect();
    for making in UNTRUSTING {
        found.extend(places_of(&code, making));
    }
    found.sort_unstable();
    found
        .into_iter()
        .map(|at| format!("{place}:{}", code[..at].matches('\n').count() + 1))
        .collect()
}

#[test]
fn every_client_the_apps_crates_make_trusts_the_process_roots() -> Result<(), Box<dyn Error>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut untrusting = Vec::new();
    for top in ["crates", "bins"] {
        let mut crates: Vec<PathBuf> = std::fs::read_dir(workspace.join(top))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<_, _>>()?;
        crates.sort();
        for dir in crates {
            let src = dir.join("src");
            let not_the_apps = NOT_THE_APPS
                .iter()
                .any(|name| dir.file_name().is_some_and(|dir| dir == *name));
            if not_the_apps || !src.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            rust_files(&src, &mut files)?;
            files.sort();
            for file in files {
                let place = file
                    .strip_prefix(&workspace)?
                    .to_string_lossy()
                    .replace('\\', "/");
                untrusting.extend(untrusting_clients(&place, &std::fs::read_to_string(&file)?));
            }
        }
    }
    assert!(
        untrusting.is_empty(),
        "clients that trust reqwest's roots alone: {untrusting:?}"
    );
    Ok(())
}

#[test]
fn a_client_trusting_reqwests_roots_alone_is_found() {
    let made = "fn a() {\n    let client = reqwest::Client::builder()\n        .build();\n}\n";
    assert_eq!(untrusting_clients("x/src/a.rs", made), ["x/src/a.rs:2"]);
    let trusting = "    let c = ou_http_kit::trusting_process_roots(reqwest::Client::builder())\n";
    assert!(untrusting_clients("x/src/a.rs", trusting).is_empty());
    let split = "    let client = trusting_process_roots(\n        Client::builder(),\n    )\n";
    assert!(untrusting_clients("x/src/a.rs", split).is_empty());
    let own = "Some(path) => trusting_only(Client::builder(), &bundle),\n";
    assert!(untrusting_clients("x/src/a.rs", own).is_empty());
    let alone = "Some(_) => reqwest::Client::builder()\n        .tls_built_in_root_certs(false),\n";
    assert!(untrusting_clients("x/src/a.rs", alone).is_empty());
    let later = "reqwest::Client::builder().timeout(t).tls_built_in_root_certs(false)\n";
    assert_eq!(untrusting_clients("x/src/a.rs", later), ["x/src/a.rs:1"]);
    let preconfigured = "match reqwest::Client::builder()\n        .use_preconfigured_tls(tls)\n";
    assert!(untrusting_clients("x/src/a.rs", preconfigured).is_empty());
    let preconfigured_later = "reqwest::Client::builder().timeout(t).use_preconfigured_tls(tls)\n";
    assert_eq!(
        untrusting_clients("x/src/a.rs", preconfigured_later),
        ["x/src/a.rs:1"]
    );
    assert!(untrusting_clients("crates/ou-db-ch/src/client.rs", made).is_empty());
    assert_eq!(
        untrusting_clients(
            "x/src/b.rs",
            "let c = Client::new(); // made\nreqwest::get(u);\n"
        ),
        ["x/src/b.rs:1", "x/src/b.rs:2"]
    );
    // An example in a page is not a client made.
    let shown = "const RUST: &str = r#\"\nlet client = Client::new();\n\"#;\nClient::new();\n";
    assert_eq!(untrusting_clients("x/src/c.rs", shown), ["x/src/c.rs:4"]);
    // A longer name, and what a comment says, are not a client made.
    assert!(untrusting_clients("x/src/c.rs", "let llm = LLMClient::new();\n").is_empty());
    assert!(untrusting_clients("x/src/c.rs", "// (`Client::new()`) fails too\n").is_empty());
}
