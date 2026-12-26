//! What every program does before anything else. It is this test binary run again, as all of it
//! is the process's own.

use rustls::crypto::CryptoProvider;
use rustls::SignatureScheme;
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Set for the process a test starts.
const ROLE: &str = "OU_TEST_START_PROCESS";

const TEST: &str = "start::a_program_has_chosen_the_cryptography_of_its_tls_and_ends_on_a_panic";

/// What the `main` of every program begins with.
const START: &str = "ou_runtime::start_program();";

/// What the `main` of the server's two editions is: a function of their library, which begins
/// with [`START`] for both.
const SERVERS_START: &str = "oneuptime::run(";

/// The programs that keep a global Runner's JavaScript step apart, which link one crate alone,
/// the one that starts the probe with its rights and becomes it, and the one that opens a port
/// below 1024 for it. They open no connection.
const WITHOUT_CONNECTIONS: [&str; 5] = [
    "rust/bins/oneuptime-runner/src/bin/javascript-sandbox-no-network.rs",
    "rust/bins/oneuptime-runner/src/bin/javascript-sandbox-step.rs",
    "rust/bins/oneuptime-runner/src/bin/javascript-sandbox.rs",
    "rust/crates/ou-probe/src/bin/oneuptime-network-rights.rs",
    "rust/crates/ou-probe/src/bin/oneuptime-open-port.rs",
];

#[test]
fn a_program_has_chosen_the_cryptography_of_its_tls_and_ends_on_a_panic() -> TestResult {
    if std::env::var_os(ROLE).is_some() {
        ou_runtime::start_program();
        let chosen = CryptoProvider::get_default().ok_or("nothing was chosen")?;
        // Only aws-lc-rs knows it.
        let p521 = SignatureScheme::ECDSA_NISTP521_SHA512;
        let schemes = chosen.signature_verification_algorithms.supported_schemes();
        println!("takes P-521: {}", schemes.contains(&p521));
        let nothing: Vec<u8> = Vec::new();
        let _ = std::thread::spawn(move || nothing[0]).join();
        println!("still running");
        return Ok(());
    }
    let ended = Command::new(std::env::current_exe()?)
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, "1")
        .output()?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    assert!(printed.contains("takes P-521: true"), "{printed}");
    assert!(!printed.contains("still running"), "{printed}");
    assert!(!ended.status.success(), "{:?}", ended.status);
    Ok(())
}

/// A program that leaves it out ends on the first connection for which a library asks rustls
/// for the program's choice of cryptography.
#[test]
fn every_program_begins_with_it() -> TestResult {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut programs = Vec::new();
    for packages in ["rust/bins", "rust/crates", "ee/Rust"] {
        // A copy of the source may come without the Enterprise Edition.
        if packages == "ee/Rust" && !repository.join(packages).is_dir() {
            continue;
        }
        for package in std::fs::read_dir(repository.join(packages))? {
            let package = package?.path();
            if package.join("Cargo.toml").is_file() {
                programs.extend(programs_of(&package)?);
            }
        }
    }
    let mut named = Vec::new();
    let mut without = Vec::new();
    for program in programs {
        let name = program.strip_prefix(&repository)?.display().to_string();
        let code = std::fs::read_to_string(&program)?;
        let first = first_statement(&code, "fn main()").unwrap_or_default();
        if first != START
            && !first.starts_with(SERVERS_START)
            && !WITHOUT_CONNECTIONS.contains(&name.as_str())
        {
            without.push(name.clone());
        }
        named.push(name);
    }
    assert!(
        without.is_empty(),
        "the `main` of each of these is to begin with `{START}`: {without:?}"
    );
    // One found by its place, one in `src/bin` and one its manifest names.
    for known in [
        "rust/bins/oneuptime/src/main.rs",
        "rust/crates/ou-app/src/bin/oneuptime-healthcheck.rs",
        "rust/crates/ou-ai-eval/src/main.rs",
    ] {
        assert!(named.iter().any(|name| name == known), "{known}: {named:?}");
    }
    let server = std::fs::read_to_string(repository.join("rust/bins/oneuptime/src/lib.rs"))?;
    assert_eq!(first_statement(&server, "pub async fn run("), Some(START));
    Ok(())
}

/// The file with the `main` of each program of the package in `folder`.
fn programs_of(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = vec![folder.join("src/main.rs")];
    if let Ok(files) = std::fs::read_dir(folder.join("src/bin")) {
        for file in files {
            let file = file?.path();
            found.push(if file.is_dir() {
                file.join("main.rs")
            } else {
                file
            });
        }
    }
    let manifest = std::fs::read_to_string(folder.join("Cargo.toml"))?;
    for program in manifest.split("[[bin]]").skip(1) {
        let settings = program.split("\n[").next().unwrap_or_default();
        found.extend(
            settings
                .lines()
                .filter_map(|line| line.strip_prefix("path = "))
                .map(|path| folder.join(path.trim_matches('"'))),
        );
    }
    found.retain(|file| file.is_file());
    found.sort();
    found.dedup();
    Ok(found)
}

/// The first line of `function`'s body that is no comment.
fn first_statement<'a>(code: &'a str, function: &str) -> Option<&'a str> {
    let (_, function) = code.split_once(function)?;
    let (_, body) = function.split_once("{\n")?;
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("//"))
}
