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
pub mod clickhouse;
pub mod compose;
pub mod console;
pub mod doctor;
pub mod dumps;
pub mod files;
pub mod http;
pub mod ingress;
pub mod init;
pub mod install;
pub mod postgres;
pub mod report;
pub mod restore;
pub mod runner;
pub mod secrets;
pub mod settings;
pub mod verify;
pub mod wait_for;

use std::time::Duration;

/// `oneuptime init`, `doctor`, `backup` and `restore`.
#[derive(Debug, clap::Subcommand)]
pub enum OpsCommand {
    /// Write config.env for a Docker Compose install, as the installer and npm start write it, and link .env to it for docker compose.
    Init(init::InitArgs),
    /// Check this Docker Compose install, as `npm run doctor` does.
    Doctor(doctor::DoctorArgs),
    /// Back this Docker Compose install up, as `npm run backup` (backup.sh) does.
    Backup(backup::BackupArgs),
    /// Restore a backup into this Docker Compose install, as `npm run restore` (restore.sh) does.
    Restore(restore::RestoreArgs),
    /// Wait until a datastore takes TCP connections, as the Helm chart's migrate Job does before it migrates.
    WaitFor(wait_for::WaitForArgs),
    /// Wait some seconds, as a pod's preStop hook does while its endpoints drain.
    Sleep(SleepArgs),
    /// Tell OneUptime how a backup went, as `node scripts/backup-check-in.js` does in the app's pod.
    #[command(disable_help_flag = true)]
    BackupCheckIn(backup_check_in::BackupCheckInArgs),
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
        OpsCommand::WaitFor(args) => wait_for::main(&args).await,
        OpsCommand::BackupCheckIn(args) => backup_check_in::main(&args).await,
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
