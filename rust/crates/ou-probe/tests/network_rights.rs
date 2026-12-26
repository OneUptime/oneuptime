//! The program the probe's image starts with, in a place without the rights it hands on. That it
//! hands them on is tested with the image (`Tests/Ops/ProbeImageRuntime.test.js`).
#![cfg(target_os = "linux")]

use std::error::Error;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_oneuptime-network-rights");

#[test]
fn the_command_runs_in_the_place_of_the_program() -> Result<(), Box<dyn Error>> {
    let child = Command::new(PROGRAM)
        .args([
            "/bin/sh",
            "-c",
            r#"printf '%s|' "$$" "$@" "$NAMED"; exit 7"#,
        ])
        .args(["sh", "an argument", ""])
        .env("NAMED", OsStr::from_bytes(b"a=b\n\xff"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // The same process: signals to stop reach the probe itself.
    let mut expected = format!("{}|an argument||a=b\n", child.id()).into_bytes();
    expected.extend(b"\xff|");
    let ended = child.wait_with_output()?;
    assert_eq!(ended.stdout, expected);
    assert_eq!(String::from_utf8(ended.stderr)?, "");
    assert_eq!(ended.status.code(), Some(7));
    Ok(())
}

#[test]
fn what_cannot_be_started_is_said() -> Result<(), Box<dyn Error>> {
    let missing = Command::new(PROGRAM).arg("/no/such/program").output()?;
    let said = String::from_utf8(missing.stderr)?;
    assert!(said.contains("/no/such/program did not start: "), "{said}");
    assert_eq!(missing.status.code(), Some(1));

    let none = Command::new(PROGRAM).output()?;
    let said = String::from_utf8(none.stderr)?;
    assert!(
        said.starts_with("Usage: oneuptime-network-rights "),
        "{said}"
    );
    assert_eq!(none.status.code(), Some(2));
    Ok(())
}
