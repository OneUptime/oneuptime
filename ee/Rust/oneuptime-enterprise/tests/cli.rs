//! The compiled `oneuptime-enterprise` binary: the Community binary's commands, with
//! the Enterprise module in it.

use std::process::Command;

use ou_ee::server::SERVER_MODULE_SENTINEL;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn it_runs_the_community_commands_with_the_enterprise_module_in_it() -> TestResult {
    let binary = env!("CARGO_BIN_EXE_oneuptime-enterprise");

    let checked = Command::new(binary)
        .args(["--role", "all", "--check-config"])
        .output()?;
    assert!(checked.status.success(), "{checked:?}");
    let config: Value = serde_json::from_slice(&checked.stdout)?;
    assert_eq!(config["role"], "all");

    // What the Community binary refuses, this one refuses as it does.
    let refused = Command::new(binary)
        .args(["--role", "bogus", "--check-config"])
        .output()?;
    assert!(!refused.status.success());

    // The marker the image checks look for: the module is in the binary.
    let bytes = std::fs::read(binary)?;
    let marker = SERVER_MODULE_SENTINEL.as_bytes();
    assert!(bytes.windows(marker.len()).any(|window| window == marker));
    Ok(())
}

/// This workspace is built with the settings that `rust/` is built with (`.cargo/config.toml`).
#[cfg(target_os = "linux")]
#[test]
fn its_memory_goes_back_after_a_second_as_the_community_binarys_does() -> TestResult {
    let ended = Command::new(env!("CARGO_BIN_EXE_oneuptime-enterprise"))
        .arg("--version")
        .env("_RJEM_MALLOC_CONF", "stats_print:true")
        .output()?;
    let said = String::from_utf8(ended.stderr)?;
    assert!(said.contains("opt.dirty_decay_ms: 1000 "), "{said}");
    Ok(())
}
