//! PostgreSQL's tools, run as backup.sh and restore.sh run them: from the
//! `postgres` image in Docker on the host's network (the default), or from a
//! folder of this server's own (`--postgres-tools`), whose major version must
//! read and write the same dumps.

use std::fmt;
use std::path::{Path, PathBuf};

use url::Url;

use crate::encryption_key_check::{KEY_CHECK_TABLE, PENDING_REHASH_TABLE, SAMPLE_TABLES};
use crate::runner::Command;
use crate::settings::Environment;

/// Where a dump is, in the container.
pub const CONTAINER_FOLDER: &str = "/var/lib/postgresql/data";

/// What waits or runs in OneUptime's own queue, when each workflow with a schedule runs next, how
/// far telemetry is stored, who still has to get an email to all users, and what the server keeps
/// of its work under way. backup.sh and the Enterprise Edition's backups leave out the same tables.
const QUEUE_TABLES: [&str; 13] = [
    "ou_jobs",
    "ou_job_dead_letters",
    "ou_job_list_items",
    "ou_cron_leases",
    "ou_incoming_request_lists",
    "ou_incoming_requests",
    "ou_kept_values",
    "ou_kept_members",
    "ou_copied_values",
    "ou_waiting_telemetry",
    "ou_stored_telemetry",
    "ou_workflow_schedules",
    "ou_emails_to_all_users_readers",
];

/// The network a tool's container runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Network {
    /// Docker's own.
    None,
    /// The host's (`--net=host`).
    Host,
    /// The host's, with `host.docker.internal` this server.
    HostAndDockerName,
}

/// Where pg_dump, pg_restore and psql come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PgTools {
    /// `docker run --net=host --rm <image> /usr/bin/<tool>`.
    Docker {
        /// `${IMAGE_REGISTRY:+$IMAGE_REGISTRY/}postgres:${POSTGRES_VERSION:-15}`.
        image: String,
    },
    /// `<folder>/<tool>`.
    Local {
        /// The folder of pg_dump, pg_restore and psql.
        folder: PathBuf,
    },
}

/// The image the scripts run PostgreSQL's tools from.
pub fn postgres_image(env: &Environment) -> String {
    let registry = env.get("IMAGE_REGISTRY").unwrap_or_default();
    let prefix = if registry.is_empty() {
        String::new()
    } else {
        format!("{registry}/")
    };
    format!("{prefix}postgres:{}", env.or("POSTGRES_VERSION", "15"))
}

/// A database to connect to, as the scripts name it.
#[derive(Clone, PartialEq, Eq)]
pub struct PgTarget {
    /// Its host, as config.env says it.
    pub host: String,
    /// Its port.
    pub port: String,
    /// Its database.
    pub name: String,
    /// Who connects.
    pub user: String,
    /// Their password (PGPASSWORD).
    pub password: String,
}

impl fmt::Debug for PgTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTarget")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("name", &self.name)
            .field("user", &self.user)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

impl PgTarget {
    /// `postgresql://user@host:port/name`, as pg_dump is given it.
    pub fn url(&self) -> String {
        self.url_of(&self.name)
    }

    /// The URL of another database on the same server, with username, IPv6 host,
    /// and database name escaped via [`url::Url`] (`#16155`).
    pub fn url_of(&self, database: &str) -> String {
        let Ok(mut url) = Url::parse("postgresql://localhost") else {
            return String::new();
        };
        let host_value = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let _ = url.set_host(Some(&host_value));
        if let Ok(port) = self.port.parse::<u16>() {
            let _ = url.set_port(Some(port));
        }
        if !self.user.is_empty() {
            let _ = url.set_username(&self.user);
        }
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.clear();
            segments.push(database);
        }
        url.into()
    }
}

impl PgTools {
    /// Docker's, unless a folder of tools is given.
    pub fn of(env: &Environment, folder: Option<&Path>) -> Self {
        match folder {
            Some(folder) => Self::Local {
                folder: folder.to_path_buf(),
            },
            None => Self::Docker {
                image: postgres_image(env),
            },
        }
    }

    /// `tool` with `args`; `mount` is the folder its files are in, which
    /// Docker mounts at [`CONTAINER_FOLDER`]; `host_network` runs it on the
    /// host's network, with `host.docker.internal` this server.
    fn command(
        &self,
        tool: &str,
        args: Vec<String>,
        mount: Option<&Path>,
        password: Option<&str>,
        network: Network,
    ) -> Command {
        let mut command = match self {
            Self::Docker { image } => {
                let mut docker = Vec::new();
                docker.push("run".to_string());
                if network != Network::None {
                    docker.push("--net=host".to_string());
                }
                docker.push("--rm".to_string());
                if password.is_some() {
                    docker.extend(["-e".to_string(), "PGPASSWORD".to_string()]);
                }
                if network == Network::HostAndDockerName {
                    docker.push("--add-host=host.docker.internal:127.0.0.1".to_string());
                }
                if let Some(mount) = mount {
                    docker.push(format!("--volume={}:{CONTAINER_FOLDER}", mount.display()));
                }
                docker.push(image.clone());
                docker.push(format!("/usr/bin/{tool}"));
                docker.extend(args);
                Command::new("docker", docker)
            }
            Self::Local { folder } => {
                let args = args
                    .into_iter()
                    .map(|arg| arg.replace("@host.docker.internal:", "@127.0.0.1:"))
                    .collect::<Vec<_>>();
                Command::new(&folder.join(tool).display().to_string(), args)
            }
        };
        if let Some(password) = password {
            command = command.env("PGPASSWORD", password);
        }
        command
    }

    /// psql running each of `statements` on `database`, as restore.sh's
    /// `restore_psql` does: stopping at the first that fails, and printing
    /// each value of what they select on a line.
    pub fn psql(&self, target: &PgTarget, database: &str, statements: &[String]) -> Command {
        let mut args: Vec<String> = [
            "--no-psqlrc",
            "--quiet",
            "--tuples-only",
            "--no-align",
            "--set=ON_ERROR_STOP=1",
        ]
        .iter()
        .map(|flag| flag.to_string())
        .collect();
        args.push(format!("--dbname={}", target.url_of(database)));
        args.extend(
            statements
                .iter()
                .map(|statement| format!("--command={statement}")),
        );
        self.command(
            "psql",
            args,
            None,
            Some(&target.password),
            Network::HostAndDockerName,
        )
    }

    /// `pg_isready`, `df`, `createdb`, `pg_restore` or `psql` run in the
    /// scratch container `name`, as BackupVerify.sh runs them.
    pub fn in_container(name: &str, tool: &str, args: &[&str]) -> Command {
        let mut all = vec!["exec".to_string(), name.to_string(), tool.to_string()];
        all.extend(args.iter().map(|arg| arg.to_string()));
        Command::new("docker", all)
    }

    /// The path a file of `folder` has for the tool.
    pub fn path_of(&self, folder: &Path, name: &str) -> String {
        match self {
            Self::Docker { .. } => format!("{CONTAINER_FOLDER}/{name}"),
            Self::Local { .. } => folder.join(name).display().to_string(),
        }
    }

    /// pg_dump of `target` into `folder/partial`, as backup.sh runs it. `is_running` says whether
    /// OneUptime runs: what waits in its queue has run then by the time the backup is restored,
    /// and is left out, as it would run again (#17692).
    pub fn dump(
        &self,
        target: &PgTarget,
        folder: &Path,
        partial: &str,
        is_running: bool,
    ) -> Command {
        let mut args = vec!["--format=custom".to_string()];
        if is_running {
            let left_out = QUEUE_TABLES.iter();
            args.extend(left_out.map(|table| format!("--exclude-table-data=public.{table}")));
        }
        args.push(format!("--dbname={}", target.url()));
        args.push(format!("--file={}", self.path_of(folder, partial)));
        self.command(
            "pg_dump",
            args,
            Some(folder),
            Some(&target.password),
            Network::Host,
        )
    }

    /// pg_dump of the database restore.sh restores into, kept before it is replaced.
    pub fn safety_dump(&self, target: &PgTarget, folder: &Path, partial: &str) -> Command {
        let args = vec![
            "--format=custom".to_string(),
            format!("--dbname={}", target.url()),
            format!("--file={}", self.path_of(folder, partial)),
        ];
        self.command(
            "pg_dump",
            args,
            Some(folder),
            Some(&target.password),
            Network::HostAndDockerName,
        )
    }

    /// `pg_restore --list`: whether pg_restore reads a dump.
    pub fn list(&self, folder: &Path, name: &str) -> Command {
        self.command(
            "pg_restore",
            vec!["--list".to_string(), self.path_of(folder, name)],
            Some(folder),
            None,
            Network::None,
        )
    }

    /// `pg_restore --data-only --file=- --table=InstanceEncryptionKeyCheck ...`:
    /// extracts key-check, pending-rehash, and legacy credential sample rows to stdout, which
    /// pg_restore writes to only when it is told so.
    pub fn extract_key_check(&self, folder: &Path, name: &str) -> Command {
        let mut args = vec![
            "--data-only".to_string(),
            "--file=-".to_string(),
            format!("--table={KEY_CHECK_TABLE}"),
            format!("--table={PENDING_REHASH_TABLE}"),
        ];
        args.extend(SAMPLE_TABLES.iter().map(|table| format!("--table={table}")));
        args.push(self.path_of(folder, name));
        self.command("pg_restore", args, Some(folder), None, Network::None)
    }

    /// pg_restore of a dump into `database`, as restore.sh runs it.
    pub fn restore(
        &self,
        target: &PgTarget,
        database: &str,
        folder: &Path,
        name: &str,
        role: Option<&str>,
    ) -> Command {
        let mut args: Vec<String> = [
            "--no-owner",
            "--no-acl",
            "--no-comments",
            "--no-publications",
            "--no-subscriptions",
            "--no-security-labels",
            "--exit-on-error",
        ]
        .iter()
        .map(|flag| flag.to_string())
        .collect();
        if let Some(role) = role {
            args.push(format!("--role={role}"));
        }
        args.push(format!("--dbname={}", target.url_of(database)));
        args.push(self.path_of(folder, name));
        self.command(
            "pg_restore",
            args,
            Some(folder),
            Some(&target.password),
            Network::HostAndDockerName,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pg_target_escapes_ipv6_user_and_database_and_redacts_debug_password() {
        let target = PgTarget {
            host: "::1".to_string(),
            port: "5432".to_string(),
            name: "one/uptime?a#b%20".to_string(),
            user: "ops@corp:admin".to_string(),
            password: "super-secret-pg-password".to_string(),
        };
        assert_eq!(
            target.url(),
            "postgresql://ops%40corp%3Aadmin@[::1]:5432/one%2Fuptime%3Fa%23b%2520"
        );
        assert_eq!(
            target.url_of("postgres"),
            "postgresql://ops%40corp%3Aadmin@[::1]:5432/postgres"
        );
        let debug_text = format!("{target:?}");
        assert!(
            !debug_text.contains("super-secret-pg-password"),
            "Debug must redact PgTarget password: {debug_text}"
        );
        assert!(debug_text.contains("[REDACTED]"), "{debug_text}");
    }
}
