//! PostgreSQL's password, rotated in the file `DATABASE_PASSWORD_FILE` names while the server runs
//! (#17484): the server goes on without a restart.

use std::time::Duration;

use ou_app::boot::{start, BootPolicy};
use ou_app::health::Health;
use ou_app::Datastores;
use ou_testkit::{CapturedLog, TestPgRole};
use sqlx::PgPool;

use crate::support::{Services, TestResult, LIMIT};

/// Whether PostgreSQL answers on a connection of `pool`.
async fn answers(pool: &PgPool) -> bool {
    sqlx::query("SELECT 1").execute(pool).await.is_ok()
}

/// Waits until `/status/ready` says it is ready, or not, and `replica` answers with it.
async fn until(is_ready: bool, ready: &dyn Fn() -> bool, replica: &PgPool) -> TestResult {
    let waiting = async {
        while ready() != is_ready || answers(replica).await != is_ready {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(LIMIT, waiting)
        .await
        .map_err(|_| format!("not {is_ready} within {LIMIT:?}").into())
}

#[tokio::test]
async fn a_running_server_logs_in_with_the_password_its_file_holds_by_then() -> TestResult {
    let Some(role) = TestPgRole::create("the-first-password").await? else {
        return Ok(());
    };
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("password");
    std::fs::write(&file, "the-first-password")?;
    let path = file.display().to_string();
    let host = services.env(&[]).get("DATABASE_HOST").map(String::from);
    let mut env = services.env(&[
        ("DATABASE_USERNAME", role.name()),
        ("DATABASE_PASSWORD_FILE", &path),
        ("DATABASE_READ_REPLICA_HOST", &host.unwrap_or_default()),
    ]);
    env.expand_secret_files()?;

    let log = CapturedLog::default();
    let _listening = log.listen();
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let replica = datastores.read_replica.as_ref().ok_or("a replica")?.pool();
    let health = Health::new(&datastores);
    health.watch(Duration::from_millis(50));
    let boot = start(Vec::new(), BootPolicy::default(), "OneUptime".into());
    let ready_check = health.ready_check(&boot);
    let ready = || ready_check().is_ok();
    until(true, &ready, replica).await?;

    // The database has the new password before the file does.
    role.rotate("the-second-password").await?;
    until(false, &ready, replica).await?;
    std::fs::write(&file, "the-second-password")?;
    until(true, &ready, replica).await?;

    // While there is no file, the last password read from it stays in use.
    std::fs::remove_file(&file)?;
    let is_missed = async {
        while !log.lines().iter().any(|line| line.contains("cannot read")) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(LIMIT, is_missed).await?;
    role.disconnect().await?;
    until(true, &ready, replica).await?;
    // Looked for twice more, and missed: the log said so.
    tokio::time::sleep(Duration::from_secs(2)).await;
    role.rotate("the-third-password").await?;
    std::fs::write(&file, "the-third-password")?;
    until(true, &ready, replica).await?;

    let lines = log.lines();
    let said: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("DATABASE_PASSWORD_FILE"))
        .collect();
    let changed = format!("INFO The PostgreSQL password in {path}, the file DATABASE_PASSWORD_FILE names, changed. New connections use the new one.");
    assert_eq!(said.len(), 4, "{said:?}");
    assert_eq!(*said[0], changed);
    assert!(
        said[1].starts_with(&format!(
            "ERROR DATABASE_PASSWORD_FILE is {path}, but OneUptime cannot read that file"
        )) && said[1]
            .ends_with("Until then OneUptime uses the last password it read from the file."),
        "{said:?}"
    );
    assert_eq!(*said[2], format!("INFO The PostgreSQL password is read from {path}, the file DATABASE_PASSWORD_FILE names, again."));
    assert_eq!(*said[3], changed);
    // The statements that give the role a password are the test's own.
    let mut told = lines.iter().filter(|line| !line.contains("ALTER ROLE"));
    assert!(
        !told.any(|line| ["the-first", "the-second", "the-third"]
            .iter()
            .any(|password| line.contains(password))),
        "{lines:?}"
    );
    Ok(())
}
