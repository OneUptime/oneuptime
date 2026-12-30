//! WHAT A FAILED GIT COMMAND SAYS, FOR THE PERSON WHOSE RUN IT WAS (Node's
//! `GitCommandError`, and `RepositoryManager.describeRemoteFailure`).
//!
//! A command line tells a person nothing they can act on, and is long enough to push what
//! git said past the length a run's message is kept at. So a failed git command is
//! reported by what git said went wrong: its fatal, error and remote lines, and a push's
//! rejected refs - every secret hidden, and short. Where none of those lines is there (git
//! in another language), its last lines are kept instead.

use std::fmt;

use url::Url;

use crate::governance::SecretRedactor;

/// The most of git's own words a message carries: with what the Runner says around them,
/// the message fits where OneUptime keeps a run's message (500 characters).
pub const MAX_GIT_SAYS_LENGTH: usize = 240;

/// The lines git explains a failure on, in the order it writes them.
const REASON_LINE_PREFIXES: [&str; 4] = ["fatal:", "error:", "remote:", "! ["];

/// How many of git's last lines are kept when none of them is a reason line.
const FALLBACK_LINE_COUNT: usize = 3;

/// The most reason lines read.
const MAX_REASON_LINES: usize = 20;

/// The most of each line read.
const MAX_REASON_LINE_LENGTH: usize = 2048;

/// What git and libcurl say when the server refused the credentials.
const SIGN_IN_REFUSED_PHRASES: [&str; 7] = [
    "authentication failed",
    "could not read username",
    "could not read password",
    "the requested url returned error: 401",
    "http basic: access denied",
    "invalid username or password",
    "invalid username or token",
];

/// What git says when the branch asked for is not on the remote.
const MISSING_REMOTE_BRANCH_PHRASES: [&str; 2] =
    ["not found in upstream", "could not find remote branch"];

/// What git and libcurl say when the server could not be reached at all.
const SERVER_UNREACHABLE_PHRASES: [&str; 5] = [
    "could not resolve host",
    "failed to connect to",
    "connection timed out",
    "connection refused",
    "operation timed out",
];

/// A git command that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommandError {
    /// The git command: `clone`, `push`, `checkout`.
    pub command: String,
    /// What git said went wrong, redacted and short: empty when it said nothing.
    pub git_says: String,
    /// Whether the command ran out of time and was stopped.
    pub is_timeout: bool,
    /// The same lines, whole: why it failed is read from them, so a long line a server
    /// wrote first does not hide the one that says.
    reason: String,
}

impl fmt::Display for GitCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            command, git_says, ..
        } = self;
        match (self.is_timeout, git_says.is_empty()) {
            (true, true) => write!(f, "git {command} did not finish in time and was stopped."),
            (true, false) => write!(
                f,
                "git {command} did not finish in time and was stopped. Git said: {git_says}"
            ),
            (false, true) => write!(f, "git {command} failed."),
            (false, false) => write!(f, "git {command} failed. Git said: {git_says}"),
        }
    }
}

impl std::error::Error for GitCommandError {}

/// The git command `args` runs: what follows its global options (`readCommand`).
fn read_command(args: &[&str]) -> String {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if matches!(*arg, "-c" | "-C") {
            let _ = args.next();
        } else if !arg.starts_with('-') {
            return (*arg).to_string();
        }
    }
    "command".to_string()
}

fn cut(text: &str, length: usize) -> String {
    text.chars().take(length).collect()
}

/// Git's reason, whole, from what it wrote (`readReason`): its reason lines - or, when it
/// wrote none, its last lines - joined and redacted.
fn read_reason(output: &str, redactor: &SecretRedactor) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let reasons: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| {
            REASON_LINE_PREFIXES
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .take(MAX_REASON_LINES)
        .collect();
    let kept = if reasons.is_empty() {
        let from = lines.len().saturating_sub(FALLBACK_LINE_COUNT);
        lines.get(from..).unwrap_or_default().to_vec()
    } else {
        reasons
    };
    // Each line held to a length before the redactor's patterns read it: a server can
    // write a line of megabytes.
    let joined = kept
        .iter()
        .map(|line| cut(line, MAX_REASON_LINE_LENGTH))
        .collect::<Vec<_>>()
        .join(" ");
    redactor.redact(&joined, &[])
}

impl GitCommandError {
    /// The error of the git command `args` ran, from what it wrote (`fromExecError`).
    pub fn new(args: &[&str], output: &str, is_timeout: bool, redactor: &SecretRedactor) -> Self {
        let reason = read_reason(output, redactor);
        let git_says = if reason.chars().count() > MAX_GIT_SAYS_LENGTH {
            format!("{}…", cut(&reason, MAX_GIT_SAYS_LENGTH - 1))
        } else {
            reason.clone()
        };
        Self {
            command: read_command(args),
            git_says,
            is_timeout,
            reason,
        }
    }

    fn says(&self, phrases: &[&str]) -> bool {
        let lower = self.reason.to_lowercase();
        phrases.iter().any(|phrase| lower.contains(phrase))
    }

    /// Whether the server refused the credentials git signed in with.
    pub fn is_sign_in_refusal(&self) -> bool {
        self.says(&SIGN_IN_REFUSED_PHRASES)
    }

    /// Whether the branch asked for is not on the remote.
    pub fn is_missing_remote_branch(&self) -> bool {
        self.says(&MISSING_REMOTE_BRANCH_PHRASES)
    }

    /// Whether the server could not be reached at all.
    pub fn is_server_unreachable(&self) -> bool {
        self.says(&SERVER_UNREACHABLE_PHRASES)
    }

    /// Whether a failed clone of the branch asked for may be the branch missing, so cloning
    /// the remote's default branch could work (`mayBeMissingBranch`): anything but a
    /// refused sign-in (a second one counts toward a Windows account's lockout), a server
    /// that could not be reached, or a clone that ran out of time.
    pub fn may_be_missing_branch(&self) -> bool {
        self.is_missing_remote_branch()
            || !(self.is_sign_in_refusal() || self.is_server_unreachable() || self.is_timeout)
    }
}

/// What was asked of the remote when it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteAction<'a> {
    /// The repository was being cloned.
    Clone,
    /// This branch was being pushed.
    Push(&'a str),
}

/// A clone or push of `repository` (`owner/name`) at `remote_url` that failed, said for the
/// person whose run it was (`describeRemoteFailure`): which repository, what to check, and
/// what git said. A refused sign-in says where the credentials are kept: the OneUptime
/// GitHub App's installation, or - for a repository `on_code_host` - its connection.
pub fn describe_remote_failure(
    action: RemoteAction<'_>,
    repository: &str,
    remote_url: &str,
    on_code_host: bool,
    error: &GitCommandError,
) -> String {
    let host = Url::parse(remote_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| "The Git server".to_string());
    // What could not be done, to follow "so" or to stand as a sentence.
    let (what, sentence, access) = match action {
        RemoteAction::Clone => {
            let what = format!("{repository} could not be cloned");
            (what.clone(), what, "read")
        }
        RemoteAction::Push(branch) => {
            let what = if branch.is_empty() {
                format!("branch could not be pushed to {repository}")
            } else {
                format!("branch {branch} could not be pushed to {repository}")
            };
            (format!("the {what}"), format!("The {what}"), "write to")
        }
    };
    let git_says = if error.git_says.is_empty() {
        String::new()
    } else {
        format!(" Git said: {}", error.git_says)
    };
    if error.is_sign_in_refusal() {
        let check = if on_code_host {
            format!("Check the username and the password or token it is connected with in Code, and that they may {access} the repository.")
        } else {
            "Check that the OneUptime GitHub App is still installed with access to the repository."
                .to_string()
        };
        return format!(
            "{host} refused the credentials OneUptime signed in with, so {what}. {check}{git_says}"
        );
    }
    if error.is_timeout {
        return format!("Git did not finish in time and was stopped, so {what}.{git_says}");
    }
    if error.is_server_unreachable() {
        return format!("{host} could not be reached, so {what}.{git_says}");
    }
    format!("{sentence}.{git_says}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMOTE: &str = "https://git.example.com/acme/app.git";

    fn failed(args: &[&str], output: &str) -> GitCommandError {
        GitCommandError::new(args, output, false, &SecretRedactor::new())
    }

    #[test]
    fn a_failure_says_what_git_said_and_not_the_command_line() {
        let redactor = SecretRedactor::new();
        redactor.register("glpat-a-secret-of-this-run", "repository-token");
        let error = GitCommandError::new(
            &["-c", "http.followRedirects=false", "push", "-u", "origin", "fix"],
            "To https://git.example.com/acme/app.git\n ! [rejected]        fix -> fix (fetch first)\nerror: failed to push some refs with glpat-a-secret-of-this-run\nhint: Updates were rejected\n",
            false,
            &redactor,
        );
        assert_eq!(error.command, "push");
        let said = error.to_string();
        assert!(
            said.starts_with(
                "git push failed. Git said: ! [rejected]        fix -> fix (fetch first) error: failed to push some refs with "
            ),
            "{said}"
        );
        assert!(!said.contains("hint:"), "{said}");
        assert!(!said.contains("glpat-a-secret-of-this-run"), "{said}");
    }

    #[test]
    fn the_last_lines_stand_in_where_none_is_a_reason() {
        let error = failed(&["status"], "un\ndeux\ntrois\nquatre\n\n");
        assert_eq!(error.git_says, "deux trois quatre");
        assert_eq!(failed(&["status"], "").to_string(), "git status failed.");
    }

    #[test]
    fn a_long_reason_is_cut_but_why_it_failed_is_read_whole() {
        let error = failed(
            &["clone"],
            &format!(
                "remote: {}\nfatal: Authentication failed for 'https://git.example.com/'",
                "x".repeat(400)
            ),
        );
        assert_eq!(error.git_says.chars().count(), MAX_GIT_SAYS_LENGTH);
        assert!(error.git_says.ends_with('…'));
        assert!(error.is_sign_in_refusal());
        assert!(!error.may_be_missing_branch());
    }

    #[test]
    fn only_a_failure_another_branch_could_cure_is_tried_again() {
        let missing = failed(
            &["clone"],
            "warning: Could not find remote branch master to clone.\nfatal: Remote branch master not found in upstream origin",
        );
        assert!(missing.is_missing_remote_branch() && missing.may_be_missing_branch());
        let unreachable = failed(
            &["clone"],
            "fatal: unable to access 'https://git.example.com/': Could not resolve host: git.example.com",
        );
        assert!(unreachable.is_server_unreachable() && !unreachable.may_be_missing_branch());
        let stopped = GitCommandError::new(&["clone"], "", true, &SecretRedactor::new());
        assert!(!stopped.may_be_missing_branch());
        assert_eq!(
            stopped.to_string(),
            "git clone did not finish in time and was stopped."
        );
    }

    #[test]
    fn a_remote_failure_names_the_repository_and_what_to_check() {
        let refused = failed(&["clone"], "fatal: Authentication failed for 'x'");
        assert_eq!(
            describe_remote_failure(RemoteAction::Clone, "acme/app", REMOTE, true, &refused),
            "git.example.com refused the credentials OneUptime signed in with, so acme/app could not be cloned. Check the username and the password or token it is connected with in Code, and that they may read the repository. Git said: fatal: Authentication failed for 'x'"
        );
        assert_eq!(
            describe_remote_failure(
                RemoteAction::Push("fix"),
                "acme/app",
                "https://github.com/acme/app.git",
                false,
                &refused
            ),
            "github.com refused the credentials OneUptime signed in with, so the branch fix could not be pushed to acme/app. Check that the OneUptime GitHub App is still installed with access to the repository. Git said: fatal: Authentication failed for 'x'"
        );
        let rejected = failed(&["push"], "error: failed to push some refs");
        assert_eq!(
            describe_remote_failure(RemoteAction::Push("fix"), "acme/app", REMOTE, true, &rejected),
            "The branch fix could not be pushed to acme/app. Git said: error: failed to push some refs"
        );
        let unreachable = failed(&["clone"], "fatal: Could not resolve host: git.example.com");
        assert_eq!(
            describe_remote_failure(RemoteAction::Clone, "acme/app", REMOTE, true, &unreachable),
            "git.example.com could not be reached, so acme/app could not be cloned. Git said: fatal: Could not resolve host: git.example.com"
        );
    }
}
