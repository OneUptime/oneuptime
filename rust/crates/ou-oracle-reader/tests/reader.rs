//! The server's side of the reader, with a shell in place of the process that reads.

#![cfg(unix)]

use ou_database_agent::rows::Cell;
use ou_oracle_reader::{Login, OracleReader};
use std::process::Command;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn login() -> Login {
    Login {
        user: "reader".to_string(),
        password: "secret".to_string(),
        connect_string: "db.example.com:1521/ORCL".to_string(),
        connect_timeout: Duration::from_secs(10),
        statement_timeout: Duration::from_secs(10),
    }
}

/// A reader whose process does `script`.
fn reader(script: &str) -> Result<OracleReader, String> {
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", script]);
    OracleReader::connect_through(shell, login())
}

fn refused(read: Result<Vec<ou_database_agent::rows::Row>, String>) -> String {
    read.err().unwrap_or_default()
}

/// A stack that is used up ends a process by `SIGABRT`, wherever it is.
#[test]
fn a_process_that_ends_in_the_middle_of_an_answer_is_an_error() -> TestResult {
    let script = r#"
        read -r login; echo '"Done"'
        read -r query; echo '{"Row":[["a",{"Int":1}]]}'; printf '{"Row":[["a"'
        kill -ABRT $$
    "#;
    let mut reader = reader(script)?;
    for _ in 0..2 {
        let ended = refused(reader.query("SELECT 1 FROM dual".to_string(), Vec::new(), 10));
        assert!(ended.contains("ended before it had answered"), "{ended}");
    }
    reader.close();
    Ok(())
}

#[test]
fn the_process_sees_none_of_the_servers_settings() -> TestResult {
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let script = r#"
        read -r login; echo '"Done"'
        read -r query; echo "{\"Row\":[[\"a\",{\"Text\":\"${CARGO_MANIFEST_DIR-none}\"}]]}"
        echo '"Done"'; read -r end
    "#;
    let mut reader = reader(script)?;
    let rows = reader.query("SELECT 1 FROM dual".to_string(), Vec::new(), 10)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("a"), &Cell::Text("none".to_string()));
    reader.close();
    Ok(())
}

#[test]
fn a_login_that_is_refused_says_why() {
    let script = r#"read -r login; echo '{"Failed":"ORA-01017: invalid username/password"}'"#;
    let why = reader(script).err().unwrap_or_default();
    assert!(why.contains("ORA-01017"), "{why}");
}

#[test]
fn a_program_that_is_not_there_is_an_error() {
    let missing = OracleReader::connect_through(Command::new("/nonexistent/program"), login());
    let why = missing.err().unwrap_or_default();
    assert!(why.contains("could not be started"), "{why}");
}
