//! The password a running server logs in to PostgreSQL with, when it is in a file
//! (`DATABASE_PASSWORD_FILE`) that changes as the password is rotated (#17484).
//!
//! A pool opens each connection with the options it was given last. So it is given new ones as
//! soon as the file holds another password. The connections that are open stay open: PostgreSQL
//! ends none of them when a password changes.

use ou_config::{ConfigError, EnvSource, PasswordFile};
use sqlx::PgPool;
use std::fmt;
use std::time::Duration;
use tokio::task::spawn_blocking;

/// How often the file is read.
const READ_EVERY: Duration = Duration::from_secs(1);

/// What became of the file, for the log. Never the password.
#[derive(Debug)]
pub enum PasswordFileNews {
    /// It holds another password.
    Changed(PasswordFile),
    /// It cannot be read.
    Unreadable(ConfigError),
    /// It can be read again.
    ReadAgain(PasswordFile),
}

impl PasswordFileNews {
    /// Writes it to the log of a process that logs with `tracing`.
    pub fn log(self) {
        match self {
            Self::Unreadable(_) => tracing::error!("{self}"),
            Self::Changed(_) | Self::ReadAgain(_) => tracing::info!("{self}"),
        }
    }
}

impl fmt::Display for PasswordFileNews {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed(file) => write!(
                f,
                "The PostgreSQL password in {}, the file DATABASE_PASSWORD_FILE names, changed. New connections use the new one.",
                file.path()
            ),
            Self::Unreadable(error) => write!(
                f,
                "{error} Until then OneUptime uses the last password it read from the file."
            ),
            Self::ReadAgain(file) => write!(
                f,
                "The PostgreSQL password is read from {}, the file DATABASE_PASSWORD_FILE names, again.",
                file.path()
            ),
        }
    }
}

/// Has each connection `pools` open from now on log in with the password that the file
/// `DATABASE_PASSWORD_FILE` names in `env` holds by then, until they are closed. `say` is told
/// what becomes of the file, each thing once. Without such a file there is nothing to do.
pub fn follow_password_file(
    env: &EnvSource,
    pools: Vec<PgPool>,
    say: impl Fn(PasswordFileNews) + Send + 'static,
) {
    if let Some(file) = env.database_password_file() {
        tokio::spawn(follow(file.clone(), pools, say));
    }
}

async fn follow(file: PasswordFile, pools: Vec<PgPool>, say: impl Fn(PasswordFileNews)) {
    let mut given: Option<String> = None;
    let mut is_unreadable = false;
    while !pools.iter().all(PgPool::is_closed) {
        let reads = file.clone();
        // A file of a network's file system may keep its reader waiting.
        let Ok(read) = spawn_blocking(move || reads.read()).await else {
            return;
        };
        match read {
            Ok(password) => {
                if is_unreadable {
                    is_unreadable = false;
                    say(PasswordFileNews::ReadAgain(file.clone()));
                }
                if given.as_ref() != Some(&password) {
                    for pool in &pools {
                        let options = pool.connect_options().as_ref().clone();
                        pool.set_connect_options(options.password(&password));
                    }
                    if given.replace(password).is_some() {
                        say(PasswordFileNews::Changed(file.clone()));
                    }
                }
            }
            Err(error) => {
                if !is_unreadable {
                    is_unreadable = true;
                    say(PasswordFileNews::Unreadable(error));
                }
            }
        }
        tokio::time::sleep(READ_EVERY).await;
    }
}
