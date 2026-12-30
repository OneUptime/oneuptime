//! `oneuptime init`, `doctor`, `backup` and `restore` (ou-ops), and what the
//! Helm chart runs inside the app image (`wait-for`, `sleep`,
//! `backup-check-in`): run before anything reads OneUptime's own
//! configuration, as the scripts they replace run before OneUptime starts,
//! and exit with the scripts' own codes.

use std::ffi::OsString;

use clap::Parser;

use crate::{Cli, Command};

/// Whether `command` is one of ou-ops'.
pub(crate) fn is_ops_command(command: &Command) -> bool {
    matches!(command, Command::Ops(_))
}

/// Runs the ou-ops command `args` name, if they name one: its exit code.
pub(crate) async fn run_ops_command(args: Vec<OsString>) -> Option<u8> {
    if args.get(1).and_then(|arg| arg.to_str()) == Some("doctor")
        && args
            .iter()
            .skip(2)
            .any(|arg| arg.to_str() == Some("--quickstart"))
    {
        let quickstart_args: Vec<String> = args
            .iter()
            .skip(2)
            .filter(|arg| arg.to_str() != Some("--quickstart"))
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let code = ou_ops::doctor::quickstart::main(&quickstart_args).await;
        return Some(u8::try_from(code).unwrap_or(1));
    }
    let Command::Ops(command) = Cli::try_parse_from(args).ok()?.command? else {
        return None;
    };
    Some(u8::try_from(ou_ops::run(command).await).unwrap_or(1))
}

/// What `run_cli` says of an ou-ops command, which `main` runs first.
pub(crate) fn refused() -> String {
    "oneuptime init, doctor, backup, restore, update, upgrade-postgres, rollback, rotate-encryption-secret, adopt-encryption-secret, wait-for, sleep, backup-check-in and in-container run from the command line only.".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_ou_ops_commands_run_here() -> std::io::Result<()> {
        assert_eq!(
            run_ops_command(vec![
                "oneuptime".into(),
                "migrate".into(),
                "--dry-run".into()
            ])
            .await,
            None
        );
        assert_eq!(run_ops_command(vec!["oneuptime".into()]).await, None);
        assert_eq!(
            run_ops_command(vec!["oneuptime".into(), "--no-such-flag".into()]).await,
            None
        );
        assert!(!is_ops_command(&Command::Migrate {
            dry_run: false,
            allow_major_skip: false,
            check_connection: false
        }));
        assert!(refused().contains("doctor"));
        let folder = tempfile::tempdir()?;
        let invalid = run_ops_command(vec![
            "oneuptime".into(),
            "doctor".into(),
            "--fix".into(),
            "--json".into(),
            "--folder".into(),
            folder.path().into(),
        ])
        .await;
        assert_eq!(invalid, Some(2));
        assert_eq!(std::fs::read_dir(folder.path())?.count(), 0);
        let quickstart_help = run_ops_command(vec![
            "oneuptime".into(),
            "doctor".into(),
            "--quickstart".into(),
            "--help".into(),
        ])
        .await;
        assert_eq!(quickstart_help, Some(0));
        let quickstart_invalid = run_ops_command(vec![
            "oneuptime".into(),
            "doctor".into(),
            "--quickstart".into(),
            "--json".into(),
            "--fix".into(),
        ])
        .await;
        assert_eq!(quickstart_invalid, Some(2));
        Ok(())
    }

    #[tokio::test]
    async fn run_cli_never_starts_a_server_for_an_ou_ops_command() {
        let mut env = ou_config::EnvSource::new();
        let said = crate::run_cli(["oneuptime", "doctor", "--json"], &mut env, None).await;
        assert_eq!(said, Err(refused()));
        let said_qs = crate::run_cli(
            ["oneuptime", "doctor", "--quickstart", "--json"],
            &mut env,
            None,
        )
        .await;
        assert_eq!(said_qs, Err(refused()));
    }
}
