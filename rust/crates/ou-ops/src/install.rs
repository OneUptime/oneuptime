//! A Docker Compose install as backup.sh and restore.sh see it: its folder,
//! and config.env's settings over the environment's, as
//! Scripts/Install/WithConfig.sh exports them.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::compose::{compose, words};
use crate::dumps::{clean_version, package_version};
use crate::postgres::PgTarget;
use crate::runner::Runner;
use crate::settings::{Environment, Settings};
use crate::CONFIG_FILE;

/// What a command runs with: commands, the time, the environment, waiting.
pub struct Context<'a> {
    /// Runs docker and PostgreSQL's tools.
    pub runner: &'a dyn Runner,
    /// Now, for names and ages.
    pub now: DateTime<Utc>,
    /// The process's environment, which config.env's settings override.
    pub process: HashMap<String, String>,
    /// Waits between two tries.
    pub pause: &'a dyn Fn(Duration),
}

impl std::fmt::Debug for Context<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl Context<'static> {
    /// This server's: its processes, clock and environment.
    pub fn of_this_server() -> Self {
        Self {
            runner: &crate::runner::SystemRunner,
            now: Utc::now(),
            process: std::env::vars().collect(),
            pause: &std::thread::sleep,
        }
    }
}

/// The install a command runs on.
#[derive(Debug, Clone)]
pub struct Install {
    /// Its folder, where config.env is.
    pub folder: PathBuf,
    /// config.env's settings over the environment's.
    pub env: Environment,
}

impl Install {
    /// The install in `folder`; a folder without config.env has the environment's settings.
    pub fn load(folder: &Path, process: HashMap<String, String>) -> Self {
        let folder = std::path::absolute(folder).unwrap_or(folder.to_path_buf());
        let config = fs::read_to_string(folder.join(CONFIG_FILE)).unwrap_or_default();
        Self {
            env: Environment::new(Settings::parse(&config), process),
            folder,
        }
    }

    /// `resolve_backup_directory`: a folder setting, from the install's folder.
    pub fn directory(&self, value: &str) -> PathBuf {
        let value = if value.is_empty() { "./Backups" } else { value };
        if value == "/Backups" && !Path::new("/Backups").is_dir() {
            return self.folder.join("Backups");
        }
        match value.strip_prefix("./") {
            _ if value.starts_with('/') => PathBuf::from(value),
            Some(rest) => self.folder.join(rest),
            None => self.folder.join(value),
        }
    }

    /// `backup_dumps_installed_version`: what the app container says, else package.json's.
    pub fn installed_version(&self, runner: &dyn Runner) -> String {
        let said = runner.run(&compose(
            &self.folder,
            &self.env,
            &words(&["exec", "-T", "app", "printenv", "APP_VERSION"]),
        ));
        let version = clean_version(if said.succeeded() { &said.stdout } else { "" });
        if !version.is_empty() {
            return version;
        }
        let package = fs::read_to_string(self.folder.join("package.json")).unwrap_or_default();
        clean_version(&package_version(&package).unwrap_or_default())
    }

    /// A password setting, or DATABASE_PASSWORD when it is empty or names it.
    pub fn password(&self, name: &str) -> String {
        match self.env.get(name).unwrap_or_default() {
            "" | "${DATABASE_PASSWORD}" | "$DATABASE_PASSWORD" => {
                self.env.or("DATABASE_PASSWORD", "")
            }
            password => password.to_string(),
        }
    }

    /// The database `DATABASE_<kind>_*` names (`BACKUP` or `RESTORE`).
    pub fn target(&self, kind: &str, default_host: &str) -> PgTarget {
        let setting = |name: &str| format!("DATABASE_{kind}_{name}");
        PgTarget {
            host: self.env.or(&setting("HOST"), default_host),
            port: self.env.or(
                &setting("PORT"),
                &self.env.or("DATABASE_PUBLISHED_PORT", "5400"),
            ),
            name: self.env.or(&setting("NAME"), "oneuptimedb"),
            user: self.env.or(&setting("USERNAME"), "postgres"),
            password: self.password(&setting("PASSWORD")),
        }
    }
}
