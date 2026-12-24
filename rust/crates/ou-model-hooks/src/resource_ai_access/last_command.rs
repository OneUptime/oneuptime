//! What a command OneUptime AI ran says of its access to where it ran, and the record of it that
//! the AI agent page of the cluster or resource shows ("Last verified", "Last command error"):
//! `isAccessFailure` and `recordOutcome...` of Node's `KubectlJobRunner` and
//! `ResourceCommandJobRunner`, for what an investigation, a fix and a connection test ran.
//!
//! A command that succeeded proves the access works. One that failed is recorded only when the
//! access failed it: nobody took it, the agent refused it, or it could not reach what it runs on
//! or was not let in. That a pod is gone says nothing of the access: it is no error of the page,
//! and clears none.

use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use super::AiResourceType;

/// How a job's error starts when its agent stopped the program at its time limit.
const STOPPED_AT_TIMEOUT: &str = "Killed (timeout";
/// Where what a program wrote of its errors starts in the output its agent reports: its last
/// section.
const STDERR_SECTION: &str = "[stderr]\n";
/// The most characters of an error the page keeps.
const MAX_ERROR_CHARS: usize = 500;

/// Where a command ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandPlace {
    /// The Kubernetes cluster with this id.
    Cluster(Uuid),
    /// The resource of this kind with this id.
    Resource(AiResourceType, Uuid),
}

impl CommandPlace {
    const fn table(self) -> &'static str {
        match self {
            Self::Cluster(_) => "KubernetesCluster",
            Self::Resource(kind, _) => kind.table(),
        }
    }

    const fn id(self) -> Uuid {
        match self {
            Self::Cluster(id) | Self::Resource(_, id) => id,
        }
    }
}

/// A command that ended, as its job tells it.
#[derive(Debug, Clone, Copy, Default)]
pub struct EndedCommand<'a> {
    /// How its job stands (`RunnerJobStatus`).
    pub status: &'a str,
    /// What it exited with.
    pub exit_code: Option<i32>,
    /// What it printed.
    pub output: &'a str,
    /// Why its job failed, as its agent said it.
    pub error_message: &'a str,
    /// The program it started, on a resource.
    pub program: &'a str,
}

impl EndedCommand<'_> {
    /// Whether it succeeded.
    fn succeeded(&self) -> bool {
        self.status == "Succeeded"
    }

    /// Whether it failed because of OneUptime AI's access to `place`, and not because of what it
    /// asked for (`isAccessFailure`). One that somebody took back before it ran says nothing of
    /// the access.
    fn failed_by_access(&self, place: CommandPlace) -> bool {
        if self.succeeded() || self.status == "Cancelled" {
            return false;
        }
        let was_stopped = self.error_message.starts_with(STOPPED_AT_TIMEOUT);
        let ended_by_itself = self.exit_code.is_some() || !self.output.trim().is_empty();
        if was_stopped || !ended_by_itself || self.status == "TimedOut" {
            return true;
        }
        // Only what the program said of its errors: what it read of the cluster or resource, a
        // pod's log say, can hold any words.
        let stderr = self
            .output
            .rfind(STDERR_SECTION)
            .map_or("", |at| &self.output[at + STDERR_SECTION.len()..]);
        stderr
            .lines()
            .chain(self.error_message.lines())
            .map(|line| without_exit_code(line.trim()).to_ascii_lowercase())
            .any(|line| match place {
                CommandPlace::Cluster(_) => kubectl_had_no_access(&line),
                CommandPlace::Resource(..) => program_had_no_access(self.program, &line),
            })
    }
}

/// `line` without the exit code an agent writes before a program's last words.
fn without_exit_code(line: &str) -> &str {
    let Some(rest) = line.strip_prefix("Exit code ") else {
        return line;
    };
    let after = rest.strip_prefix('?').unwrap_or_else(|| {
        rest.strip_prefix('-')
            .unwrap_or(rest)
            .trim_start_matches(|c: char| c.is_ascii_digit())
    });
    match after.strip_prefix(':') {
        Some(said) => said.trim_start(),
        None if after.is_empty() => "",
        None => line,
    }
}

fn holds_any(line: &str, words: &[&str]) -> bool {
    words.iter().any(|words| line.contains(words))
}

/// Whether `line` holds `first` and, after it, `then`.
fn holds_in_turn(line: &str, first: &str, then: &str) -> bool {
    line.split_once(first)
        .is_some_and(|(_, rest)| rest.contains(then))
}

/// What kubectl says of a node it was passed on to - the kubelet that keeps a pod's log - or of
/// a container that is gone: never of the access, whatever else the line says.
const ON_A_NODE: &[&str] = &[
    "error dialing backend",
    "unable to upgrade connection",
    "error upgrading connection",
    "container not found",
    ":10250/",
    "forbidden (user=",
];

/// A change that would be taken from nobody: the access works.
const CHANGE_REJECTED: &[&str] = &[
    "admission webhook",
    "violates podsecurity",
    "exceeded quota",
    "because it is being terminated",
];

/// What kubectl says when it could not reach the API server, or was not let in.
const NO_KUBECTL_ACCESS: &[&str] = &[
    "error from server (forbidden)",
    " is forbidden: ",
    "(unauthorized)",
    "you must be logged in to the server",
    "the server has asked for the client to provide credentials",
    "unable to connect to the server",
    "no configuration has been provided",
    "connection refused",
    "no such host",
    "dial tcp ",
    "i/o timeout",
    "tls handshake timeout",
    "x509: ",
    "context deadline exceeded",
    "net/http: request canceled",
];

/// Whether `line` of kubectl's errors, in lower case, says that it could not reach the cluster's
/// API server or was not let in. A line the API server itself answered with is about the access
/// only where it refused the caller: "connection refused" there is of something behind it.
fn kubectl_had_no_access(line: &str) -> bool {
    if holds_any(line, ON_A_NODE) {
        return false;
    }
    if line.starts_with("error from server") {
        let refused_the_caller = line.starts_with("error from server (forbidden)")
            || holds_in_turn(line, " is forbidden: user \"", "\" cannot ")
            || holds_any(
                line,
                &[
                    "(unauthorized)",
                    "the server has asked for the client to provide credentials",
                ],
            );
        return refused_the_caller && !holds_any(line, CHANGE_REJECTED);
    }
    holds_any(line, NO_KUBECTL_ACCESS)
        || holds_in_turn(line, "the connection to the server ", " was refused")
}

/// What any program says when it could not reach what it runs on, or was not let in.
const NO_ACCESS: &[&str] = &[
    "connection refused",
    "econnrefused",
    "econnreset",
    "ehostunreach",
    "enetunreach",
    "etimedout",
    "enotfound",
    "eai_again",
    "no such host",
    "no route to host",
    "network is unreachable",
    "dial tcp ",
    "dial unix ",
    "i/o timeout",
    "tls handshake timeout",
    "x509: ",
    "certificate verify failed",
    "certificate has expired",
    "certificate is not trusted",
    "certificate signed by unknown authority",
    "self-signed certificate",
    "self signed certificate",
    "unauthorized",
    "unauthorised",
    "authentication fail",
    "permission denied while trying to connect",
    "access denied for user",
    "password authentication failed",
];

/// What `program` says of it in words of its own.
fn own_words_of(program: &str) -> &'static [&'static str] {
    match program {
        "docker" => &[
            "cannot connect to the docker daemon",
            "error during connect",
            "is the docker daemon running?",
            "this node is not a swarm manager",
        ],
        "pvesh" => &["permission check failed", "invalid pve ticket"],
        "govc" => &[
            "cannot complete login",
            "incorrect user name or password",
            "notauthenticated",
            "serverfaultcode: permission to perform this operation was denied",
        ],
        "ceph" => &[
            "error connecting to the cluster",
            "rados permission denied",
            "[errno 13]",
            "monclient(hunting)",
            "authenticate timed out",
        ],
        "db" => &[
            "noauth",
            "wrongpass",
            "too many connections",
            "could not connect to server",
            "server selection timed out",
        ],
        "systemctl" => &["failed to connect to bus", "nsenter: "],
        "journalctl" => &["nsenter: "],
        "cloud" => &[
            "did not accept the credentials of ",
            "did not accept the token of ",
        ],
        _ => &[],
    }
}

/// Whether `line` of the errors of `program`, in lower case, says that it could not reach the
/// resource or was not let in.
fn program_had_no_access(program: &str, line: &str) -> bool {
    let holds_word = |word: &str| {
        line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|part| part == word)
    };
    holds_any(line, NO_ACCESS)
        || holds_any(line, own_words_of(program))
        // Proxmox answers 596 for a node it could not reach.
        || (program == "pvesh" && holds_word("596"))
        // A cloud that refuses a change for the resource's state (HTTP 400) let the caller in.
        || (program == "cloud"
            && holds_any(line, &["aws refused ", "azure refused ", "google cloud refused "])
            && holds_any(line, &["(http 401", "(http 403"]))
}

/// Records on the AI agent page of `place`, in the project, what `ended` says of the access
/// there: that it works, or `why` it does not. Best effort, as the command has ended all the
/// same: a record that cannot be written is logged.
pub async fn record(
    pool: &PgPool,
    project_id: Uuid,
    place: CommandPlace,
    ended: &EndedCommand<'_>,
    why: &str,
) {
    let changes = if ended.succeeded() {
        r#""aiAccessLastVerifiedAt" = now(), "aiAccessLastError" = NULL"#
    } else if ended.failed_by_access(place) {
        r#""aiAccessLastError" = $3"#
    } else {
        return;
    };
    let table = place.table();
    let sql = format!(
        r#"UPDATE "{table}" SET {changes}, "updatedAt" = now()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let mut update = sqlx::query(AssertSqlSafe(sql))
        .bind(place.id())
        .bind(project_id);
    if !ended.succeeded() {
        let why = Some(why.trim()).filter(|why| !why.is_empty());
        let why: String = why
            .unwrap_or("Command failed.")
            .chars()
            .take(MAX_ERROR_CHARS)
            .collect();
        update = update.bind(why);
    }
    if let Err(error) = update.execute(pool).await {
        tracing::error!(
            %project_id,
            "AI access: could not record what a command said of {table} {}: {error}",
            place.id()
        );
    }
}

#[cfg(test)]
#[path = "last_command_tests.rs"]
mod tests;
