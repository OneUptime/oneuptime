//! `oneuptime init`, `oneuptime doctor`, `oneuptime backup` and
//! `oneuptime restore`: what a self-hoster runs on a Docker Compose install,
//! ported from the Node and bash scripts they replace (`Scripts/Install`,
//! `backup.sh`, `restore.sh`). Each module names its Node or bash twin; what
//! they say, write and exit with is theirs, so an install can move between
//! them in either direction.
//!
//! And what the Helm chart runs inside the app image, which holds no
//! shell or Node.js: `oneuptime wait-for`, `sleep` and `backup-check-in`.

pub mod backup;
pub mod backup_check_in;
mod before_update;
pub mod clickhouse;
pub mod compose;
pub mod console;
pub mod doctor;
pub mod dumps;
pub mod encryption_key_check;
pub mod encryption_secret;
mod fetch_release;
pub mod files;
pub mod http;
pub mod in_container;
pub mod in_container_diagnose;
pub mod ingress;
pub mod init;
pub mod install;
mod is_up;
pub mod memory_budget;
pub mod migration_sql;
mod modes;
mod node_queues;
pub mod offsite;
pub mod postgres;
pub mod preflight_checks;
pub mod release_migrations;
pub mod report;
pub mod restore;
pub mod rollback;
pub mod rollback_check;
pub mod runner;
pub mod secrets;
pub mod settings;
mod start;
mod turned_off_services;
pub mod update;
pub mod update_check;
pub mod upgrade_postgres;
pub mod verify;
pub mod wait_for;

use std::time::Duration;

/// `oneuptime` operational and lifecycle subcommands.
#[derive(Debug, clap::Subcommand)]
pub enum OpsCommand {
    /// Write config.env for a Docker Compose install, as the installer and npm start write it, and link .env to it for docker compose.
    Init(Box<init::InitArgs>),
    /// Check this Docker Compose install, as `npm run doctor` does.
    Doctor(doctor::DoctorArgs),
    /// Back this Docker Compose install up, as `npm run backup` (backup.sh) does.
    Backup(backup::BackupArgs),
    /// Restore a backup into this Docker Compose install, as `npm run restore` (restore.sh) does.
    Restore(restore::RestoreArgs),
    /// Update this Docker Compose install, as `npm run update` does.
    Update(update::UpdateArgs),
    /// Upgrade the bundled PostgreSQL container to a newer major version, as `npm run upgrade-postgres` does.
    UpgradePostgres(upgrade_postgres::UpgradePostgresArgs),
    /// Roll this Docker Compose install back to an earlier release, as `npm run rollback` does.
    Rollback(rollback::RollbackArgs),
    /// Rotate ENCRYPTION_SECRET safely across config.env and PostgreSQL, as `npm run rotate-encryption-secret` does.
    RotateEncryptionSecret(encryption_secret::RotateEncryptionSecretArgs),
    /// Adopt ENCRYPTION_SECRET as the database's key when the previous key is lost, as `npm run adopt-encryption-secret` does.
    AdoptEncryptionSecret(encryption_secret::AdoptEncryptionSecretArgs),
    /// Wait until a datastore takes TCP connections, as the Helm chart's migrate Job does before it migrates.
    WaitFor(wait_for::WaitForArgs),
    /// Wait some seconds, as a pod's preStop hook does while its endpoints drain.
    Sleep(SleepArgs),
    /// Tell OneUptime how a backup went, as `node scripts/backup-check-in.js` does in the app's pod.
    #[command(disable_help_flag = true)]
    BackupCheckIn(backup_check_in::BackupCheckInArgs),
    /// Run distroless in-container health and diagnostic helpers inside the app container.
    InContainer(in_container::InContainerArgs),
}

/// `oneuptime sleep`'s options.
#[derive(Debug, Clone, clap::Args)]
pub struct SleepArgs {
    /// How many seconds.
    pub seconds: u64,
}

/// Runs `command` on this server's terminal: its exit code.
pub async fn run(command: OpsCommand) -> i32 {
    match command {
        OpsCommand::Init(args) => init::main(&args),
        OpsCommand::Doctor(args) => doctor::main(&args).await,
        OpsCommand::Backup(args) => backup::main(&args).await,
        OpsCommand::Restore(args) => restore::main(&args).await,
        OpsCommand::Update(args) => update::main(&args).await,
        OpsCommand::UpgradePostgres(args) => upgrade_postgres::main(&args).await,
        OpsCommand::Rollback(args) => rollback::main(&args).await,
        OpsCommand::RotateEncryptionSecret(args) => encryption_secret::main_rotate(&args).await,
        OpsCommand::AdoptEncryptionSecret(args) => encryption_secret::main_adopt(&args).await,
        OpsCommand::WaitFor(args) => wait_for::main(&args).await,
        OpsCommand::BackupCheckIn(args) => backup_check_in::main(&args).await,
        OpsCommand::InContainer(args) => in_container::main(&args).await,
        OpsCommand::Sleep(args) => {
            tokio::time::sleep(Duration::from_secs(args.seconds)).await;
            0
        }
    }
}

/// The file every command reads its settings from, in the install's folder.
pub const CONFIG_FILE: &str = "config.env";

/// The template a new `config.env` is made from.
pub const CONFIG_TEMPLATE: &str = "config.example.env";

/// Where OneUptime's guides live.
pub const GUIDES_ORIGIN: &str = "https://oneuptime.com";
