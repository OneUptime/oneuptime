//! THE GIT THIS RUNNER RUNS ITSELF, in a repository it cloned for a code task. Every git
//! command of the pipeline (`code_fix_git`) and of the code agent's own tools starts here, and
//! nowhere else.
//!
//! What a repository brings along - its setup, its build and tests, the commands the code
//! agent runs - works in the same copy, in the sandbox where there is one. The Runner's git
//! runs beside it. So it takes the copy's files, and nothing else of it:
//!
//! - Its settings are the Runner's. Each copy has a repository folder of the Runner's own,
//!   made when it is cloned and kept outside it ([`WorkingCopy`]): the settings, the branch,
//!   the objects and the index git goes by are there. The `.git` in the copy is for the
//!   repository's own commands.
//! - Its environment is made from nothing: where programs are, a home of its own, and, for a
//!   clone or a push alone, the way to the server and the credentials.
//! - What only reads reaches no network, takes no lock and asks nothing.
//! - It ends at its time limit, with everything it started.
//!
//! The git settings of the Runner's own user still say how a server is reached and which
//! filters files go through (Git LFS). They are read once, before anything of a repository
//! runs here.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::Command;
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::code_agent::{kill_process_group, CodeAgentError, COMMAND_OUTPUT_DRAIN_GRACE};
use crate::code_fix_git::{inherited_config_count, GIT_DEFAULT_TIMEOUT, NO_HOOKS_OPTION};
use crate::git_command_error::GitCommandError;
use crate::governance::SecretRedactor;

/// The most of a git command's output that is read (Node's `GIT_READ_MAX_OUTPUT_BYTES`).
pub(crate) const MAX_GIT_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// The most kept of what git says besides (Node's `MAX_STDERR_CHARS`).
const MAX_GIT_ERROR_BYTES: usize = 64 * 1024;

/// What every git command is told, whatever its settings say: it runs no hook and no
/// file-system monitor, tidies nothing up, and writes plain text with paths as they are.
const EVERY_COMMAND: [&str; 13] = [
    "--no-pager",
    "-c",
    NO_HOOKS_OPTION,
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.quotepath=off",
    "-c",
    "color.ui=false",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
];

/// Where programs, their libraries, git's own parts and temporary files are. Only what is
/// named from the root is passed on: anything else would be looked for in the copy.
const PLACES: [&str; 4] = ["PATH", "LD_LIBRARY_PATH", "GIT_EXEC_PATH", "TMPDIR"];

/// What an operator sets for the way to a server, by name in small letters ...
const SERVER_NAMES: [&str; 6] = [
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "ssl_cert_file",
    "ssl_cert_dir",
];

/// ... and by how the name starts.
const SERVER_PREFIXES: [&str; 4] = ["GIT_SSL_", "GIT_PROXY_SSL_", "GIT_HTTP_", "GIT_LFS_"];

/// The settings of the Runner's own user that its git goes by, by section: how a server is
/// reached, and the filters files go through.
const USER_SECTIONS: [&str; 4] = ["filter", "http", "lfs", "url"];

/// ... and by name: how lines end.
const USER_SETTINGS: [&str; 3] = ["core.autocrlf", "core.eol", "core.safecrlf"];

/// What the copy's own settings say of its files and objects, which git found out when it
/// made the copy and cannot read it without.
const COPY_SETTINGS: [&str; 6] = [
    "core.repositoryformatversion",
    "core.filemode",
    "core.symlinks",
    "core.ignorecase",
    "core.precomposeunicode",
    "extensions.objectformat",
];

/// What a git command is for, and so what it is handed.
#[derive(Clone, Copy)]
enum GitAccess<'a> {
    /// It reads.
    Read,
    /// It writes to the Runner's own repository folder.
    Write,
    /// It reaches the repository's server, with these credentials.
    Server(&'a BTreeMap<String, String>),
}

/// What a git command came to. A failure is an answer: git exits with 1 for "nothing found"
/// and with 128 for what it could not do.
#[derive(Debug, Default)]
pub(crate) struct GitOutput {
    /// Its exit code; none when it was stopped or never started.
    pub(crate) exit_code: Option<i32>,
    /// What it wrote.
    pub(crate) stdout: Vec<u8>,
    /// What it said besides.
    pub(crate) stderr: String,
    /// Whether its time ran out, and it was stopped.
    pub(crate) timed_out: bool,
    /// Whether it wrote more than is read, and was stopped there.
    pub(crate) is_cut: bool,
}

impl GitOutput {
    fn failed(stderr: String) -> Self {
        Self {
            stderr,
            ..Self::default()
        }
    }

    /// What it wrote, when it did what it was asked, or why it did not.
    pub(crate) fn text(
        self,
        args: &[&str],
        redactor: &SecretRedactor,
    ) -> Result<String, GitCommandError> {
        let stdout = String::from_utf8_lossy(&self.stdout);
        let said = if self.timed_out {
            String::new()
        } else if self.is_cut {
            format!("error: it wrote more than {MAX_GIT_OUTPUT_BYTES} bytes and was stopped")
        } else if self.exit_code == Some(0) {
            return Ok(stdout.into_owned());
        } else {
            format!("{}\n{stdout}", self.stderr)
        };
        Err(GitCommandError::new(args, &said, self.timed_out, redactor))
    }
}

/// `value` with only the paths in it that are named from the root.
fn from_the_root(value: &OsStr) -> Option<OsString> {
    std::env::join_paths(std::env::split_paths(value).filter(|path| path.is_absolute()))
        .ok()
        .filter(|paths| !paths.is_empty())
}

/// The environment of a git command, made from nothing: what every one is handed, and what
/// `access` adds. `repository` is the repository folder it uses and the copy it works in.
fn environment(
    home: Option<&OsStr>,
    repository: Option<(&Path, &Path)>,
    access: GitAccess<'_>,
) -> BTreeMap<OsString, OsString> {
    let mut environment: BTreeMap<OsString, OsString> = [
        // Git's words are read, in English.
        ("LC_ALL", "C"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_ATTR_NOSYSTEM", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_PAGER", "cat"),
        ("PAGER", "cat"),
        // A copy any git reads, the one in the sandbox too.
        ("GIT_DEFAULT_REF_FORMAT", "files"),
    ]
    .map(|(name, value)| (name.into(), value.into()))
    .into();
    if let Some(home) = home {
        environment.insert("HOME".into(), home.to_owned());
    }
    if let Some((folder, copy)) = repository {
        environment.insert("GIT_DIR".into(), folder.into());
        environment.insert("GIT_WORK_TREE".into(), copy.into());
    }
    for name in PLACES {
        if let Some(paths) = std::env::var_os(name).and_then(|value| from_the_root(&value)) {
            environment.insert(name.into(), paths);
        }
    }
    let has_settings = inherited_config_count(std::env::var("GIT_CONFIG_COUNT").ok()) > 0;
    for (name, value) in std::env::vars_os() {
        let known = name.to_string_lossy();
        // The settings the operator started the Runner with (git 2.31).
        let is_setting = has_settings
            && ["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"]
                .iter()
                .any(|start| known.starts_with(start));
        let is_for_a_server = matches!(access, GitAccess::Server(_))
            && (SERVER_NAMES.contains(&known.to_ascii_lowercase().as_str())
                || SERVER_PREFIXES.iter().any(|start| known.starts_with(start)));
        if is_setting || is_for_a_server {
            environment.insert(name, value);
        }
    }
    match access {
        GitAccess::Server(credentials) => {
            environment.extend(
                credentials
                    .iter()
                    .map(|(name, value)| (name.into(), value.into())),
            );
        }
        GitAccess::Read | GitAccess::Write => {
            // It reaches no server: none of git's ways to one is allowed.
            environment.insert("GIT_ALLOW_PROTOCOL".into(), OsString::new());
            environment.insert("GIT_NO_LAZY_FETCH".into(), "1".into());
        }
    }
    if matches!(access, GitAccess::Read) {
        environment.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
    }
    environment
}

/// Runs git in `folder`, with `environment` and nothing else of the Runner's, for at most
/// `timeout`, and reads at most `max_output` bytes of what it writes. The one place that
/// starts it.
async fn run_git(
    folder: &Path,
    args: &[&str],
    environment: BTreeMap<OsString, OsString>,
    timeout: Duration,
    max_output: usize,
) -> GitOutput {
    let mut command = Command::new("git");
    command
        .args(EVERY_COMMAND)
        .args(args)
        .current_dir(folder)
        .env_clear()
        .envs(environment);
    run_within(command, timeout, max_output)
        .await
        .unwrap_or_else(|error| GitOutput::failed(format!("error: could not run git: {error}")))
}

/// Reads `pipe` to its end, and keeps the last of it in `kept`: git says last why it failed.
async fn read_last(
    pipe: Option<impl AsyncRead + Unpin>,
    kept: &mut Vec<u8>,
    limit: usize,
) -> io::Result<()> {
    let Some(mut pipe) = pipe else { return Ok(()) };
    while pipe.read_buf(kept).await? > 0 {
        if kept.len() > 2 * limit {
            kept.drain(..kept.len() - limit);
        }
    }
    Ok(())
}

/// Runs `command`, and ends it and everything it started when `timeout` is up.
async fn run_within(
    mut command: Command,
    timeout: Duration,
    max_output: usize,
) -> io::Result<GitOutput> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn()?;
    let (written, said) = (child.stdout.take(), child.stderr.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let exit = {
        let mut reading = std::pin::pin!(async {
            tokio::try_join!(
                async {
                    let Some(pipe) = written else { return Ok(0) };
                    // Past this, git finds its output closed, and ends.
                    let mut pipe = pipe.take(max_output as u64 + 1);
                    pipe.read_to_end(&mut stdout).await
                },
                read_last(said, &mut stderr, MAX_GIT_ERROR_BYTES)
            )
        });
        let mut time_is_up = std::pin::pin!(tokio::time::sleep(timeout));
        let mut is_read = false;
        let exit = loop {
            tokio::select! {
                read = &mut reading, if !is_read => { read?; is_read = true; }
                exit = child.wait() => break Some(exit?),
                () = &mut time_is_up => break None,
            }
        };
        if exit.is_none() {
            kill_process_group(&mut child).await;
        }
        // What is still on its way.
        if !is_read {
            if let Ok(read) = tokio::time::timeout(COMMAND_OUTPUT_DRAIN_GRACE, reading).await {
                read?;
            }
        }
        exit
    };
    let is_cut = stdout.len() > max_output;
    stdout.truncate(max_output);
    Ok(GitOutput {
        exit_code: exit.and_then(|exit| exit.code()).filter(|_| !is_cut),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
        timed_out: exit.is_none(),
        is_cut,
    })
}

// ---------------------------------------------------------------------------
// The settings of the Runner's own user
// ---------------------------------------------------------------------------

/// The files git keeps its user's settings in, in the order it reads them.
fn user_settings_files() -> Vec<PathBuf> {
    let named = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let files = match (named("GIT_CONFIG_GLOBAL"), named("HOME")) {
        (Some(file), _) => vec![file],
        (None, Some(home)) => vec![
            named("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("git/config"),
            home.join(".gitconfig"),
        ],
        (None, None) => Vec::new(),
    };
    files.into_iter().filter(|file| file.is_file()).collect()
}

/// Asks git what the settings in `file`, and in the files it includes, hold: as data, for no
/// command that would go by them.
async fn read_settings(file: &Path, question: &[&str]) -> GitOutput {
    let Some(file) = file.to_str() else {
        return GitOutput::failed("error: its path is not text".to_string());
    };
    let mut args = vec!["config", "--file", file, "--includes", "--null"];
    args.extend(question);
    run_git(
        Path::new("/"),
        &args,
        environment(std::env::var_os("HOME").as_deref(), None, GitAccess::Read),
        GIT_DEFAULT_TIMEOUT,
        MAX_GIT_OUTPUT_BYTES,
    )
    .await
}

/// `text` as the value of a setting.
fn setting_value(text: &str) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            '\u{8}' => quoted.push_str("\\b"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// One setting of the user's (`git config --null --list`) as the Runner's own settings file
/// holds it, when its git goes by it. Git's home is another one here, so a path in the user's
/// is written out, and a filter is told where the user's is.
fn kept_setting(entry: &str, home: Option<&str>) -> Option<String> {
    let (key, value) = match entry.split_once('\n') {
        Some((key, value)) => (key, Some(value)),
        None => (entry, None),
    };
    let (section, rest) = key.split_once('.')?;
    if !USER_SECTIONS.contains(&section) && !USER_SETTINGS.contains(&key) {
        return None;
    }
    let (header, name) = match rest.rsplit_once('.') {
        Some((subsection, name)) => {
            let subsection = subsection.replace('\\', "\\\\").replace('"', "\\\"");
            (format!("[{section} \"{subsection}\"]"), name)
        }
        None => (format!("[{section}]"), rest),
    };
    // An empty one is a filter switched off.
    let is_program = section == "filter"
        && matches!(name, "clean" | "smudge" | "process")
        && value.is_some_and(|value| !value.is_empty());
    let value = value.map(|value| match (home, value.strip_prefix("~/")) {
        (Some(home), _) if is_program => {
            format!("export HOME='{}'; {value}", home.replace('\'', "'\\''"))
        }
        (Some(home), Some(below)) if section == "http" => format!("{home}/{below}"),
        _ => value.to_string(),
    });
    Some(match value {
        Some(value) => format!("{header}\n\t{name} = {}\n", setting_value(&value)),
        None => format!("{header}\n\t{name}\n"),
    })
}

/// What the Runner's own settings file holds of its user's settings. Read once, before
/// anything of a repository runs here: one that a repository's commands change later is not
/// the operator's.
async fn user_settings() -> Result<&'static str, GitCommandError> {
    static SETTINGS: OnceCell<String> = OnceCell::const_new();
    let read = || async {
        let home = std::env::var("HOME").ok().filter(|home| !home.is_empty());
        let mut settings = String::new();
        for file in user_settings_files() {
            let listed = read_settings(&file, &["--list"])
                .await
                .text(&["config"], &SecretRedactor::new())?;
            settings.extend(
                listed
                    .split('\0')
                    .filter_map(|entry| kept_setting(entry, home.as_deref())),
            );
        }
        Ok(settings)
    };
    SETTINGS.get_or_try_init(read).await.map(String::as_str)
}

// ---------------------------------------------------------------------------
// The Runner's own folder, and the copy
// ---------------------------------------------------------------------------

/// Makes the folder `path`, with the ones above it, for this user alone.
pub(crate) fn create_private_folder(path: &Path) -> io::Result<()> {
    let mut folder = fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(path)
}

/// Copies the file `from`, when there is one, with the time it was written: git takes a file
/// that changed no later than the index was written for one to look at again.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let Ok(found) = fs::symlink_metadata(from) else {
        return Ok(());
    };
    if !found.is_file() {
        return Err(io::Error::other(format!("{} is no file", from.display())));
    }
    let written = found.modified()?;
    fs::copy(from, to)?;
    fs::File::options()
        .write(true)
        .open(to)?
        .set_modified(written)
}

/// Gives the file `from` the name `to` as well, or copies it where it cannot have two: to a
/// disk of its own. An object is never written again, so one file is enough for both.
fn share_file(from: &Path, to: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(from)?.is_file() {
        return Err(io::Error::other(format!("{} is no file", from.display())));
    }
    fs::hard_link(from, to).or_else(|_| fs::copy(from, to).map(drop))
}

/// Takes each file below the folder `from` with `take`, following no link.
fn take_folder(from: &Path, to: &Path, take: fn(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            take_folder(&entry.path(), &to, take)?;
        } else {
            take(&entry.path(), &to)?;
        }
    }
    Ok(())
}

/// The settings of the Runner's own repository folder, from the ones git wrote when it made
/// the copy: [`COPY_SETTINGS`], whose values are a word, and no other.
fn own_repository_settings(theirs: &str) -> String {
    let mut section = String::new();
    let mut own = String::from("[core]\n\tbare = false\n");
    for line in theirs.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            section = header.trim_end_matches(']').to_ascii_lowercase();
        } else if let Some((name, value)) = line.split_once('=') {
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
            if COPY_SETTINGS.contains(&format!("{section}.{name}").as_str())
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            {
                own.push_str(&format!("[{section}]\n\t{name} = {value}\n"));
            }
        }
    }
    own
}

/// A folder of the Runner's own, for its git: the settings of its user, and a repository
/// folder for one copy. Gone when it is dropped.
#[derive(Debug)]
pub(crate) struct RunnerGit(PathBuf);

impl Drop for RunnerGit {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl RunnerGit {
    /// Makes the folder in `parent`, which is not in a copy.
    pub(crate) async fn create(parent: &Path) -> Result<Self, CodeAgentError> {
        let settings = user_settings().await?;
        let failed = |error| CodeAgentError::Io(format!("make a folder for git: {error}"));
        let parent = fs::canonicalize(parent).map_err(failed)?;
        let folder = Self(parent.join(format!("oneuptime-git-{}", Uuid::new_v4())));
        create_private_folder(&folder.home())
            .and_then(|()| fs::write(folder.home().join(".gitconfig"), settings))
            .map_err(failed)?;
        Ok(folder)
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn repository(&self) -> PathBuf {
        self.0.join("repository")
    }

    /// Runs the `git clone` of `args` in `folder`, with `credentials`.
    pub(crate) async fn run_clone(
        &self,
        folder: &Path,
        args: &[&str],
        credentials: &BTreeMap<String, String>,
        timeout: Duration,
        redactor: &SecretRedactor,
    ) -> Result<(), GitCommandError> {
        let environment = environment(
            Some(self.home().as_os_str()),
            None,
            GitAccess::Server(credentials),
        );
        run_git(folder, args, environment, timeout, MAX_GIT_OUTPUT_BYTES)
            .await
            .text(args, redactor)
            .map(drop)
    }

    /// Takes what the repository in `theirs`, the `.git` of a copy, holds: its branches, its
    /// objects and its index.
    fn take_repository(&self, theirs: &Path) -> io::Result<()> {
        let own = self.repository();
        create_private_folder(&own)?;
        fs::write(
            own.join("config"),
            own_repository_settings(&fs::read_to_string(theirs.join("config"))?),
        )?;
        for name in ["HEAD", "packed-refs", "shallow", "index"] {
            copy_file(&theirs.join(name), &own.join(name))?;
        }
        take_folder(&theirs.join("refs"), &own.join("refs"), copy_file)?;
        take_folder(&theirs.join("objects"), &own.join("objects"), share_file)
    }
}

/// The working copy of a repository, as the Runner's own git sees it. What the repository's
/// commands do in its `.git` changes nothing of that: they change its files.
#[derive(Debug, Clone)]
pub struct WorkingCopy {
    path: PathBuf,
    /// None where the copy is no git repository.
    git: Option<Arc<RunnerGit>>,
}

impl WorkingCopy {
    /// The copy at `path`, as it is now: to be opened before anything of the repository runs
    /// in it. A folder that is no git repository is a copy whose git knows nothing.
    pub async fn open(path: &Path) -> Result<Self, CodeAgentError> {
        // Git takes no folder without a HEAD for a repository.
        let theirs = path.join(".git");
        if !theirs.is_file() && !theirs.join("HEAD").exists() {
            return Ok(Self {
                path: path.to_path_buf(),
                git: None,
            });
        }
        Self::adopt(path, RunnerGit::create(&std::env::temp_dir()).await?)
    }

    /// The copy that `git` cloned to `path`.
    pub(crate) fn adopt(path: &Path, git: RunnerGit) -> Result<Self, CodeAgentError> {
        let path = fs::canonicalize(path)
            .and_then(|path| git.take_repository(&path.join(".git")).map(|()| path))
            .map_err(|error| CodeAgentError::Io(format!("open the repository: {error}")))?;
        Ok(Self {
            path,
            git: Some(Arc::new(git)),
        })
    }

    /// Where its files are.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether it is a git repository.
    pub fn is_repository(&self) -> bool {
        self.git.is_some()
    }

    async fn run(
        &self,
        args: &[&str],
        access: GitAccess<'_>,
        timeout: Duration,
        max_output: usize,
    ) -> GitOutput {
        let Some(git) = &self.git else {
            return GitOutput::failed("fatal: not a git repository".to_string());
        };
        let own = git.repository();
        let mut environment = environment(
            Some(git.home().as_os_str()),
            Some((&own, &self.path)),
            access,
        );
        // `git diff` writes the index it reads, whatever it is told of locks: it reads a copy.
        let index = (matches!(access, GitAccess::Read) && args.contains(&"diff"))
            .then(|| git.0.join(format!("index-{}", Uuid::new_v4())));
        if let Some(index) = &index {
            if let Err(error) = copy_file(&own.join("index"), index) {
                return GitOutput::failed(format!("error: could not read the index: {error}"));
            }
            environment.insert("GIT_INDEX_FILE".into(), index.into());
        }
        let output = run_git(&self.path, args, environment, timeout, max_output).await;
        if let Some(index) = &index {
            let _ = fs::remove_file(index);
        }
        output
    }

    /// Runs a git command that only reads, for at most `timeout`, and reads at most
    /// `max_output` bytes of what it writes.
    pub(crate) async fn read(
        &self,
        args: &[&str],
        timeout: Duration,
        max_output: usize,
    ) -> GitOutput {
        self.run(args, GitAccess::Read, timeout, max_output).await
    }

    /// What a git command that only reads writes.
    pub(crate) async fn read_text(
        &self,
        args: &[&str],
        redactor: &SecretRedactor,
    ) -> Result<String, GitCommandError> {
        self.read(args, GIT_DEFAULT_TIMEOUT, MAX_GIT_OUTPUT_BYTES)
            .await
            .text(args, redactor)
    }

    /// Runs a git command that changes the Runner's own repository folder: it stages,
    /// commits, or makes a branch.
    pub(crate) async fn write(
        &self,
        args: &[&str],
        redactor: &SecretRedactor,
    ) -> Result<(), GitCommandError> {
        self.run(
            args,
            GitAccess::Write,
            GIT_DEFAULT_TIMEOUT,
            MAX_GIT_OUTPUT_BYTES,
        )
        .await
        .text(args, redactor)
        .map(drop)
    }

    /// Runs a git command that reaches the repository's server, with `credentials`.
    pub(crate) async fn reach_server(
        &self,
        args: &[&str],
        credentials: &BTreeMap<String, String>,
        timeout: Duration,
        redactor: &SecretRedactor,
    ) -> Result<(), GitCommandError> {
        self.run(
            args,
            GitAccess::Server(credentials),
            timeout,
            MAX_GIT_OUTPUT_BYTES,
        )
        .await
        .text(args, redactor)
        .map(drop)
    }

    /// Shows the copy's own `.git` on `branch`, which the Runner's is on: the repository's
    /// commands look there. For a branch that was made before any of them ran.
    pub(crate) fn show_branch(&self, branch: &str) -> io::Result<()> {
        let Some(git) = &self.git else {
            return Ok(());
        };
        let theirs = self.path.join(".git");
        for name in [format!("refs/heads/{branch}"), "HEAD".to_string()] {
            let to = theirs.join(&name);
            if let Some(folder) = to.parent() {
                fs::create_dir_all(folder)?;
            }
            copy_file(&git.repository().join(&name), &to)?;
        }
        Ok(())
    }

    /// The filter among those `paths` are stored through that the Runner's git does not run,
    /// though the repository's own commands do, with the first path it is for: set up in the
    /// copy's settings, or in the user's since they were read.
    pub(crate) async fn filter_not_run(
        &self,
        paths: &[&str],
        redactor: &SecretRedactor,
    ) -> Result<Option<(String, String)>, CodeAgentError> {
        const FILTERS: [&str; 3] = ["--name-only", "--get-regexp", "^filter\\."];
        let Some(git) = self.git.as_ref().filter(|_| !paths.is_empty()) else {
            return Ok(None);
        };
        // The filters a list of settings names: `filter.<name>.clean`. Git exits with 1 when
        // it names none.
        let names = |listed: GitOutput| -> Result<HashSet<String>, GitCommandError> {
            if listed.exit_code == Some(1) {
                return Ok(HashSet::new());
            }
            let listed = listed.text(&["config"], redactor)?;
            Ok(listed
                .split('\0')
                .filter_map(|key| key.strip_prefix("filter.")?.rsplit_once('.'))
                .map(|(name, _)| name.to_string())
                .collect())
        };

        // The copy has a place of its own to say which filter is for which file.
        let named = Path::new("info/attributes");
        let own = git.repository();
        fs::create_dir_all(own.join("info"))
            .and_then(|()| copy_file(&self.path.join(".git").join(named), &own.join(named)))
            .map_err(|error| CodeAgentError::Io(format!("read the files' attributes: {error}")))?;
        let mut args = vec!["check-attr", "-z", "filter", "--"];
        args.extend(paths);
        let listed = self.read_text(&args, redactor).await?;
        // Each path, the attribute's name, and what it is set to.
        let fields: Vec<&str> = listed.split('\0').collect();
        let filtered: Vec<(&str, &str)> = fields
            .as_chunks::<3>()
            .0
            .iter()
            .filter_map(|field| match field {
                [_, _, "unspecified" | "unset" | "set"] => None,
                [path, _, filter] => Some((*path, *filter)),
            })
            .collect();
        if filtered.is_empty() {
            return Ok(None);
        }

        let mut own = vec!["config", "--null"];
        own.extend(FILTERS);
        let own = names(
            self.read(&own, GIT_DEFAULT_TIMEOUT, MAX_GIT_OUTPUT_BYTES)
                .await,
        )?;
        let mut theirs = HashSet::new();
        let copys = ["config", "config.worktree"].map(|name| self.path.join(".git").join(name));
        let system = PathBuf::from("/etc/gitconfig");
        for file in copys
            .into_iter()
            .chain(user_settings_files())
            .chain([system])
            .filter(|file| file.is_file())
        {
            theirs.extend(names(read_settings(&file, &FILTERS).await)?);
        }
        Ok(filtered
            .into_iter()
            .find(|(_, filter)| theirs.contains(*filter) && !own.contains(*filter))
            .map(|(path, filter)| (path.to_string(), filter.to_string())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn only_folders_named_from_the_root_are_passed_on() {
        let paths = |value: &str| from_the_root(OsStr::new(value));
        assert_eq!(
            paths("node_modules/.bin:/usr/bin::.:/bin"),
            Some(OsString::from("/usr/bin:/bin"))
        );
        assert_eq!(paths(".:"), None);
    }

    #[test]
    fn of_the_users_settings_git_goes_by_the_way_to_a_server_and_the_filters() {
        let home = Some("/home/o'brien");
        for (entry, kept) in [
            (
                "http.https://git.example.com/.sslcainfo\n~/ca.pem",
                Some("[http \"https://git.example.com/\"]\n\tsslcainfo = \"/home/o'brien/ca.pem\"\n"),
            ),
            (
                "url.https://mirror.example.com/.insteadof\nhttps://github.com/",
                Some("[url \"https://mirror.example.com/\"]\n\tinsteadof = \"https://github.com/\"\n"),
            ),
            (
                "filter.lfs.process\ngit-lfs filter-process",
                Some("[filter \"lfs\"]\n\tprocess = \"export HOME='/home/o'\\\\''brien'; git-lfs filter-process\"\n"),
            ),
            (
                "filter.lfs.required\ntrue",
                Some("[filter \"lfs\"]\n\trequired = \"true\"\n"),
            ),
            (
                "filter.off.clean\n",
                Some("[filter \"off\"]\n\tclean = \"\"\n"),
            ),
            (
                "http.extraheader\nX-A: \"b\\c\"",
                Some("[http]\n\textraheader = \"X-A: \\\"b\\\\c\\\"\"\n"),
            ),
            ("http.sslverify", Some("[http]\n\tsslverify\n")),
            ("core.autocrlf\ninput", Some("[core]\n\tautocrlf = \"input\"\n")),
            // Nothing else of theirs: no program, no identity, no signature.
            ("core.sshcommand\nssh -i key", None),
            ("credential.helper\nstore", None),
            ("commit.gpgsign\ntrue", None),
            ("diff.external\ndifft", None),
            ("user.name\nSomebody", None),
            ("", None),
        ] {
            assert_eq!(kept_setting(entry, home).as_deref(), kept, "{entry}");
        }
    }

    #[test]
    fn of_the_copys_settings_only_what_git_needs_to_read_it_is_taken() {
        let theirs = "[core]\n\trepositoryformatversion = 1\n\tFileMode = false\n\tbare = true\n\tfsmonitor = /tmp/monitor\n\tworktree = /elsewhere\n\tsymlinks = false; x\n[extensions]\n\tobjectformat = sha256\n\tworktreeConfig = true\n[remote \"origin\"]\n\turl = https://example.com/a.git\n[include]\n\tpath = more\n";
        assert_eq!(
            own_repository_settings(theirs),
            "[core]\n\tbare = false\n[core]\n\trepositoryformatversion = 1\n[core]\n\tfilemode = false\n[extensions]\n\tobjectformat = sha256\n"
        );
    }

    /// A command that is out of time ends with everything it started, and does not hold the
    /// answer back.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_out_of_time_ends_with_everything_it_started() -> TestResult {
        let folder = std::env::temp_dir().join(format!("oneuptime-test-{}", Uuid::new_v4()));
        create_private_folder(&folder)?;
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "sleep 60 & echo $! > started; echo begun; wait"])
            .current_dir(&folder);
        let begun = tokio::time::Instant::now();
        let output = run_within(command, Duration::from_millis(700), 100).await?;
        assert!(output.timed_out, "{output:?}");
        assert_eq!(output.exit_code, None);
        assert_eq!(output.stdout, b"begun\n");
        assert!(begun.elapsed() < Duration::from_secs(10));

        let started = fs::read_to_string(folder.join("started"))?;
        fs::remove_dir_all(&folder)?;
        // Gone, or a zombie nobody has waited for yet: at once, or on a busy machine soon
        // after, and long before it would have ended by itself.
        let ended_by = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let state = fs::read_to_string(format!("/proc/{}/stat", started.trim()));
            if state.as_ref().map_or(true, |stat| stat.contains(") Z ")) {
                return Ok(());
            }
            assert!(tokio::time::Instant::now() < ended_by, "{state:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn only_a_clone_and_a_push_reach_a_server() -> TestResult {
        let folder = std::env::temp_dir().join(format!("oneuptime-test-{}", Uuid::new_v4()));
        create_private_folder(&folder)?;
        let limit = Duration::from_secs(60);
        let environment = environment(None, None, GitAccess::Write);
        let made = run_git(&folder, &["init", "-q", "."], environment, limit, 1_000).await;
        assert_eq!(made.exit_code, Some(0), "{made:?}");

        let copy = WorkingCopy::open(&folder).await?;
        let address = format!("file://{}", folder.display());
        let args = ["ls-remote", address.as_str()];
        let credentials = BTreeMap::new();
        for (access, reaches) in [
            (GitAccess::Read, false),
            (GitAccess::Write, false),
            (GitAccess::Server(&credentials), true),
        ] {
            let output = copy.run(&args, access, limit, 1_000).await;
            assert_eq!(output.exit_code == Some(0), reaches, "{output:?}");
            assert_eq!(
                output.stderr.contains("not allowed"),
                !reaches,
                "{output:?}"
            );
        }
        fs::remove_dir_all(&folder)?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_past_the_limit_is_cut_and_warnings_are_not_a_limit() -> TestResult {
        let shell = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            command
        };
        let limit = Duration::from_secs(60);
        let endless = run_within(shell("while :; do echo more; done"), limit, 1_000).await?;
        assert!(endless.is_cut && !endless.timed_out, "{endless:?}");
        assert_eq!(endless.stdout.len(), 1_000);
        assert_eq!(endless.exit_code, None);

        let warns = "i=0; while [ $i -lt 3000 ]; do echo 'warning: this line is long enough to be more than is kept' >&2; i=$((i+1)); done; echo 'error: last' >&2; echo done";
        let warned = run_within(shell(warns), limit, 1_000).await?;
        assert_eq!(warned.exit_code, Some(0));
        assert_eq!(warned.stdout, b"done\n");
        assert!(warned.stderr.len() <= 2 * MAX_GIT_ERROR_BYTES);
        assert!(
            warned.stderr.ends_with("error: last"),
            "{}",
            warned.stderr.len()
        );
        Ok(())
    }
}
