//! The server's side of the reader, with a shell in place of the process that reads.

#![cfg(unix)]

use async_trait::async_trait;
use ou_database_agent::rows::Cell;
use ou_http_kit::Hosts;
use ou_oracle_reader::{Limits, OracleDatabase, OracleSettings};
use ou_runtime::helper_process::HANDS_MEMORY_BACK_AT_ONCE;
use std::net::{IpAddr, Ipv4Addr};
use std::process::Command;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every host is this machine.
struct ThisMachine;

#[async_trait]
impl Hosts for ThisMachine {
    async fn addresses(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
        Ok(vec![Ipv4Addr::LOCALHOST.into()])
    }
}

/// A database whose process is `command`.
async fn opened(command: Command) -> Result<OracleDatabase, String> {
    let settings = OracleSettings::read("oracle://reader:secret@db.example.com:1522/ORCL")?;
    let limits = Limits {
        connect: Duration::from_secs(10),
        statement: Duration::from_secs(10),
    };
    OracleDatabase::open_through(command, &settings, &ThisMachine, limits).await
}

/// A shell that does `script`.
fn shell(script: &str) -> Command {
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", script]);
    shell
}

async fn select(database: &OracleDatabase) -> Result<Vec<ou_database_agent::rows::Row>, String> {
    database.query("SELECT 1 FROM dual", Vec::new(), 10).await
}

/// A stack that is used up ends a process by `SIGABRT`, wherever it is.
#[tokio::test]
async fn a_process_that_ends_in_the_middle_of_an_answer_is_an_error() -> TestResult {
    let script = r#"
        read -r login; echo '"Done"'
        read -r query; echo '{"Row":[["a",{"Int":1}]]}'; printf '{"Row":[["a"'
        kill -ABRT $$
    "#;
    let database = opened(shell(script)).await?;
    for _ in 0..2 {
        let ended = select(&database).await.err().unwrap_or_default();
        assert!(ended.contains("ended before it had answered"), "{ended}");
    }
    database.close().await;
    Ok(())
}

/// The limit on its memory counts what its allocator keeps, so it is to keep nothing.
#[tokio::test]
async fn the_process_keeps_no_memory_and_sees_none_of_the_servers_settings() -> TestResult {
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let script = r#"
        read -r login; echo '"Done"'
        read -r query; echo "{\"Row\":[[\"a\",{\"Text\":\"${CARGO_MANIFEST_DIR-none}\"}]]}"
        echo "{\"Row\":[[\"a\",{\"Text\":\"$_RJEM_MALLOC_CONF\"}]]}"
        echo '"Done"'; read -r end
    "#;
    let database = opened(shell(script)).await?;
    let rows = select(&database).await?;
    let seen: Vec<_> = rows.iter().map(|row| row.get("a")).collect();
    let [none, at_once] = ["none", HANDS_MEMORY_BACK_AT_ONCE.1].map(|it| Cell::Text(it.into()));
    assert_eq!(seen, [&none, &at_once]);
    database.close().await;
    Ok(())
}

#[tokio::test]
async fn the_process_is_told_of_this_machine_alone_and_ends_when_the_database_is_closed(
) -> TestResult {
    let folder = tempfile::tempdir()?;
    let (login, end) = (folder.path().join("login"), folder.path().join("end"));
    let mut command = shell(
        r#"
        read -r login; printf '%s' "$login" > "$1"; echo '"Done"'
        read -r query; echo "$?" > "$2"
    "#,
    );
    command.arg("sh").args([&login, &end]);
    let database = opened(command).await?;
    let told = std::fs::read_to_string(login)?;
    assert!(
        told.contains("(HOST=127.0.0.1)") && told.contains("(SERVICE_NAME=ORCL)"),
        "{told}"
    );
    assert!(
        !told.contains("db.example.com") && !told.contains("(PORT=1522)"),
        "{told}"
    );
    assert!(!end.exists());
    database.close().await;
    assert_eq!(std::fs::read_to_string(end)?.trim(), "1");
    Ok(())
}

#[tokio::test]
async fn a_login_that_is_refused_says_why() {
    let script = r#"read -r login; echo '{"Failed":"ORA-01017: invalid username/password"}'"#;
    let why = opened(shell(script)).await.err().unwrap_or_default();
    assert!(why.contains("ORA-01017"), "{why}");
}

#[tokio::test]
async fn a_program_that_is_not_there_is_an_error() {
    let missing = opened(Command::new("/nonexistent/program")).await;
    let why = missing.err().unwrap_or_default();
    assert!(why.contains("could not be started"), "{why}");
}
