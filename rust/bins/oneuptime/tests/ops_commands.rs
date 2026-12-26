//! The compiled binary runs ou-ops' commands with their scripts' exit codes.

use std::path::Path;
use std::process::Command;

use ou_db_pg::run_release_migrations;
use ou_ops::release_migrations::{pending_migration_count, release_migrations_of};
use ou_ops::runner::SystemRunner;
use ou_ops::update_parity::{facts_of_psql_output, read_facts_sql, PreUpgradeFacts};

/// `command` without this process's environment, but with its coverage
/// profile file where it has one, so a coverage run counts what `command`
/// runs instead of leaving a `default_*.profraw` where it runs.
fn without_environment(command: &mut Command) -> &mut Command {
    command.env_clear();
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command
}

#[test]
fn help_and_version_are_answers_and_a_wrong_flag_is_an_error(
) -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");
    for (asked, said) in [
        (&["--help"][..], "Usage: oneuptime [OPTIONS] [COMMAND]"),
        (&["update", "--help"], "Usage: oneuptime update"),
        (&["--version"], "oneuptime "),
    ] {
        let answer = Command::new(bin).args(asked).output()?;
        assert_eq!(answer.status.code(), Some(0), "{asked:?}");
        let answer = String::from_utf8(answer.stdout)?;
        assert!(answer.contains(said), "{asked:?} says {answer}");
    }
    let wrong = Command::new(bin).arg("--no-such-flag").output()?;
    assert_eq!(wrong.status.code(), Some(1));
    assert!(String::from_utf8(wrong.stderr)?.contains("--no-such-flag"));
    Ok(())
}

#[test]
fn doctor_runs_and_exits_as_npm_run_doctor() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let folder = tempfile::tempdir()?;
    let missing = Command::new(bin)
        .arg("doctor")
        .arg("--folder")
        .arg(folder.path())
        .output()?;
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stdout).contains("config.env is missing"));
    let invalid = Command::new(bin)
        .args(["doctor", "--fix", "--json"])
        .arg("--folder")
        .arg(folder.path())
        .output()?;
    assert_eq!(invalid.status.code(), Some(2));
    let report: serde_json::Value = serde_json::from_slice(&invalid.stdout)?;
    assert_eq!(report["findings"][0]["id"], "doctor-option-invalid");
    Ok(())
}

#[test]
fn backup_and_restore_run_and_exit_as_the_scripts() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let folder = tempfile::tempdir()?;
    let fake_bin = folder.path().join("bin");
    std::fs::create_dir(&fake_bin)?;
    std::fs::write(fake_bin.join("docker"), "#!/bin/sh\nexit 1\n")?;
    std::fs::set_permissions(
        fake_bin.join("docker"),
        std::fs::Permissions::from_mode(0o755),
    )?;
    std::fs::write(folder.path().join("config.env"), "")?;
    let backup = Command::new(bin)
        .args(["backup", "--folder"])
        .arg(folder.path())
        .env("PATH", &fake_bin)
        .output()?;
    assert_eq!(backup.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&backup.stdout).contains("Backup failed: pg_dump exited with 1.")
    );
    let restore = Command::new(bin)
        .args(["restore", "--folder"])
        .arg(folder.path())
        .env("PATH", &fake_bin)
        .output()?;
    assert_eq!(restore.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&restore.stderr)
        .starts_with("Restore failed: there is no backup in "));
    // init writes config.env as the installer does, and stops where npm start stops: Docker does not answer.
    std::fs::remove_file(folder.path().join("config.env"))?;
    std::fs::write(folder.path().join("config.example.env"), "HOST=localhost\n")?;
    let init = Command::new(bin)
        .args(["init", "--host", "example.com", "--folder"])
        .arg(folder.path())
        .env("PATH", &fake_bin)
        .output()?;
    assert_eq!(init.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&init.stdout).contains("  ✗ Docker did not answer (no answer).")
    );
    assert_eq!(
        std::fs::read_to_string(folder.path().join("config.env"))?,
        "HOST=example.com\n"
    );
    Ok(())
}

#[test]
fn what_the_chart_runs_in_the_app_image_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let open = listener.local_addr()?.port().to_string();
    let wait = Command::new(bin)
        .args([
            "wait-for",
            "postgres",
            "--host",
            "127.0.0.1",
            "--port",
            &open,
        ])
        .output()?;
    assert_eq!(wait.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(wait.stdout)?,
        format!("postgres reachable at 127.0.0.1:{open}\n")
    );
    drop(listener);
    let sleep = Command::new(bin).args(["sleep", "0"]).output()?;
    assert_eq!(sleep.status.code(), Some(0));
    // backup-check-in reads its words as the script did: --help is not one of them.
    for words in [&["backup-check-in"][..], &["backup-check-in", "--help"]] {
        let usage = without_environment(Command::new(bin).args(words)).output()?;
        assert_eq!(usage.status.code(), Some(1));
        assert!(String::from_utf8(usage.stdout)?
            .starts_with("Say how the backup went: oneuptime backup-check-in succeeded"));
    }
    let shipped = without_environment(Command::new(bin).args([
        "backup-check-in",
        "failed",
        "--finished-at",
        "2026-12-04T03:00:00Z",
    ]))
    .env("ONEUPTIME_SECRET", "secret")
    .output()?;
    assert_eq!(shipped.status.code(), Some(1));
    assert!(String::from_utf8(shipped.stdout)?.starts_with(
        "OneUptime was not told that a backup failed at 2026-12-04T03:00:00.000Z: the cluster key this pod holds (oneuptimeSecret)"
    ));
    Ok(())
}

#[test]
fn lifecycle_ops_commands_run_from_oneuptime_binary() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let folder = tempfile::tempdir()?;
    for sub in [
        "update",
        "upgrade-postgres",
        "rollback",
        "rotate-encryption-secret",
        "adopt-encryption-secret",
    ] {
        let out = Command::new(bin)
            .args([sub, "--folder"])
            .arg(folder.path())
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(1),
            "{sub} stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            combined.contains("config.env"),
            "{sub} expected missing config.env message, got: {combined}"
        );
    }
    Ok(())
}

/// What the update asks a database before it backs up, answered by PostgreSQL's own psql for a
/// database of this release (#18706).
#[tokio::test]
async fn the_update_finds_nothing_to_run_in_a_database_of_this_release(
) -> Result<(), Box<dyn std::error::Error>> {
    let tools = std::env::var("OU_TEST_PG_TOOLS").unwrap_or_default();
    if tools.is_empty() {
        assert!(
            !ou_testkit::services_required(),
            "OU_TEST_PG_TOOLS names no folder of psql"
        );
        return Ok(());
    }
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let folder = tempfile::tempdir()?;
    let questions = folder.path().join("questions.sql");
    std::fs::write(&questions, read_facts_sql())?;
    let ask = || -> Result<PreUpgradeFacts, Box<dyn std::error::Error>> {
        let said = Command::new(Path::new(&tools).join("psql"))
            .args(["-X", "-w", "-q", "-t", "-A", "-v", "ON_ERROR_STOP=1", "-f"])
            .arg(&questions)
            .arg(db.url())
            .output()?;
        assert!(
            said.status.success(),
            "{}",
            String::from_utf8_lossy(&said.stderr)
        );
        Ok(facts_of_psql_output(&String::from_utf8(said.stdout)?))
    };
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let release = release_migrations_of(&SystemRunner, &here, None)
        .ok_or("this release's migrations could not be read")?;
    let pending = |facts: &PreUpgradeFacts| {
        pending_migration_count(Some(&release), facts.applied.as_deref(), &facts.own_applied)
    };
    // As the last release before 18.8 left it, all of the server's own are to run.
    assert_eq!(pending(&ask()?), Some(release.own.len()));
    // Once this release's server has started on it, none is.
    run_release_migrations(&pool).await?;
    let facts = ask()?;
    assert_eq!(pending(&facts), Some(0));
    assert!(facts.newest_migration.is_some() && facts.own_applied_at_ms.is_some());
    Ok(())
}
