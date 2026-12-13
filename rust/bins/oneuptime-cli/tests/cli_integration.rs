//! Integration tests for `oneuptime-cli`.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

#[test]
fn oneuptime_cli_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-cli");
    assert!(std::process::Command::new(bin)
        .arg("info")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .arg("nope")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret")
        .arg("info")
        .output()?
        .status
        .success());
    Ok(())
}

/// A fresh home folder for one test under the system temp folder, removed again when dropped.
struct TempHome(PathBuf);

impl TempHome {
    fn new(test: &str) -> std::io::Result<Self> {
        let path =
            std::env::temp_dir().join(format!("oneuptime-cli-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs the binary with only `HOME` set, `stdin` piped in, and its output captured. The
/// coverage tools' `LLVM_PROFILE_FILE`, when set, is passed on so the run is still measured.
fn run_with_stdin(home: &TempHome, stdin: &[u8], args: &[&str]) -> std::io::Result<Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oneuptime-cli"));
    command
        .args(args)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| name == "LLVM_PROFILE_FILE"))
        .env("HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    // Closing the pipe after writing ends the child's stdin.
    let mut pipe = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
    pipe.write_all(stdin)?;
    drop(pipe);
    child.wait_with_output()
}

const LOGIN_FROM_STDIN: &[&str] = &[
    "login",
    "--api-key-stdin",
    "--skip-verify",
    "--url",
    "https://oneuptime.example",
];

#[test]
fn login_saves_the_api_key_piped_to_stdin() -> Result<(), Box<dyn std::error::Error>> {
    let home = TempHome::new("login-stdin")?;
    let out = run_with_stdin(&home, b"piped-api-key-123456\n", LOGIN_FROM_STDIN)?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout)?,
        "Logged in successfully. Context \"default\" is now active.\n"
    );
    let config = std::fs::read_to_string(home.0.join(".oneuptime").join("config.json"))?;
    assert!(
        config.contains("\"apiKey\": \"piped-api-key-123456\""),
        "{config}"
    );
    Ok(())
}

/// `readStdinTrimmed` reads standard input as UTF-8, each byte that is not as U+FFFD, and
/// trims it: what is left is the key.
#[test]
fn login_reads_stdin_that_is_not_text_with_replacement_characters(
) -> Result<(), Box<dyn std::error::Error>> {
    let home = TempHome::new("login-binary-stdin")?;
    let out = run_with_stdin(&home, &[b' ', 0xff, b'k', 0xfe, b'\n'], LOGIN_FROM_STDIN)?;
    assert_eq!(out.status.code(), Some(0));
    let config = std::fs::read_to_string(home.0.join(".oneuptime").join("config.json"))?;
    assert!(
        config.contains("\"apiKey\": \"\u{fffd}k\u{fffd}\""),
        "{config}"
    );
    Ok(())
}

#[test]
fn login_refuses_stdin_with_no_key() -> Result<(), Box<dyn std::error::Error>> {
    let home = TempHome::new("login-blank-stdin")?;
    let out = run_with_stdin(&home, b" \t\n", LOGIN_FROM_STDIN)?;
    // A missing API key is an authentication error (exit code 2).
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(out.stderr)?,
        "Authentication error: API key is required. Run `oneuptime login` interactively, pass --api-key-stdin, or set ONEUPTIME_API_KEY.\nFind the key in Project Settings → Advanced → API Keys by how it ends, and check its Expires date there. A key is shown only once: if you no longer have it, reset it there. Then run `oneuptime login` again, or set ONEUPTIME_API_KEY.\n"
    );
    assert!(!home.0.join(".oneuptime").join("config.json").exists());
    Ok(())
}
