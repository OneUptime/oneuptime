//! Runs ONE program as an argv, never through a shell, in the sandbox every resource AI executor
//! that spawns a CLI shares (Node's `SpawnSandbox`):
//! - a CLOSED environment: exactly what the caller builds for this one command, nothing inherited
//!   from the agent - not its ingestion key, not its API tokens or passwords, not its proxy
//!   settings, not a stray `DOCKER_HOST` or `CEPH_ARGS`;
//! - a private directory per command (0700, under a parent this process owns and nobody else can
//!   read), for HOME, the working directory and whatever the tool needs (an empty
//!   `DOCKER_CONFIG`, a govc session directory), removed when the command ends and swept at
//!   start-up;
//! - no stdin; stdout capped while it is read, at [`MAX_OUTPUT_BYTES`]; only the tail of stderr
//!   kept (the reason a tool failed is at the end), cut at a line boundary so no secret loses the
//!   name the redactor finds it by; U+0000 replaced;
//! - SIGKILL to the whole process group when the time budget runs out, so a tool that forked
//!   (nsenter does) cannot hold the job open, and what it printed until then is kept.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

/// The most stdout bytes one command keeps (`MAX_RESOURCE_AGENT_OUTPUT_BYTES`).
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// stderr carries a tool's reason for failing: it gets a budget of its own, its tail.
pub const STDERR_MAX_BYTES: usize = 8 * 1024;

/// Every command's private directory lives under this parent, so an agent that died
/// mid-command can find and remove what its previous life left behind.
pub const JOB_DIR_PARENT_NAME: &str = "oneuptime-resource-ai-agent";

const JOB_DIR_PREFIX: &str = "job-";

/// Inside each job directory: an empty HOME that is also the working directory.
pub const JOB_HOME_DIR_NAME: &str = "home";

/// After the kill, how long to wait for the process to close its pipes.
pub const KILL_SETTLE: Duration = Duration::from_secs(2);

/// A standard PATH for tools spawned without one of the caller's.
pub const DEFAULT_SPAWN_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// What a NUL character becomes: a Postgres text column cannot hold it.
pub const NUL_REPLACEMENT: char = '\u{FFFD}';

/// `text` with every U+0000 replaced.
pub fn replace_nul_characters(text: &str) -> String {
    text.replace('\0', &NUL_REPLACEMENT.to_string())
}

/// The tail of a program's stderr, as the capture keeps it (`StderrTail`): at most twice
/// `max_bytes` between trims, and after a trim the last `max_bytes` from the start of a LINE, so
/// the end of a line is never kept without its start ("WORD=Sup3rS3cret" out of
/// "DB_PASSWORD=Sup3rS3cret").
#[derive(Debug, Clone)]
pub struct StderrTail {
    buffer: Vec<u8>,
    max_bytes: usize,
    skipping_partial_line: bool,
    cut: bool,
}

impl StderrTail {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_bytes,
            skipping_partial_line: false,
            cut: false,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        let mut data = chunk;
        if self.skipping_partial_line {
            let Some(newline) = data.iter().position(|byte| *byte == b'\n') else {
                return;
            };
            data = data.get(newline + 1..).unwrap_or_default();
            self.skipping_partial_line = false;
        }
        self.buffer.extend_from_slice(data);
        if self.buffer.len() <= self.max_bytes * 2 {
            return;
        }
        self.cut = true;
        let start = self.buffer.len() - self.max_bytes;
        // The byte before the cut ends a line: the tail starts with a whole one.
        if start > 0 && self.buffer.get(start - 1) == Some(&b'\n') {
            self.buffer.drain(..start);
            return;
        }
        match self
            .buffer
            .get(start..)
            .and_then(|tail| tail.iter().position(|byte| *byte == b'\n'))
        {
            Some(offset) => {
                self.buffer.drain(..start + offset + 1);
            }
            None => {
                self.buffer.clear();
                self.skipping_partial_line = true;
            }
        }
    }

    /// Whether anything was dropped.
    pub fn is_truncated(&self) -> bool {
        self.cut
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.buffer).into_owned()
    }
}

/// One command's private directory.
#[derive(Debug)]
pub struct JobDir {
    path: PathBuf,
    home: PathBuf,
}

impl JobDir {
    /// The job's private directory (0700).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `<path>/home`: empty and private; HOME and the working directory.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// A private (0700) directory inside the job directory, by a plain name.
    pub fn private_dir(&self, name: &str) -> io::Result<PathBuf> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("\"{name}\" is not a plain file or directory name."),
            ));
        }
        let target = self.path.join(name);
        std::fs::create_dir(&target)?;
        make_private(&target)?;
        Ok(target)
    }
}

impl Drop for JobDir {
    fn drop(&mut self) {
        // Best effort: the start-up sweep gets a second chance at it.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
fn make_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn make_private(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Where the job directories live.
#[cfg(not(test))]
pub fn job_dir_parent() -> PathBuf {
    std::env::temp_dir().join(JOB_DIR_PARENT_NAME)
}

/// In tests, a parent of each test's own (the thread it runs on, its process): an agent loop
/// sweeps every job directory of its parent when it starts, and one test's sweep must never
/// remove another's running command.
#[cfg(test)]
pub fn job_dir_parent() -> PathBuf {
    TEST_JOB_DIR_PARENT.with(Clone::clone)
}

#[cfg(test)]
thread_local! {
    static TEST_JOB_DIR_PARENT: PathBuf = std::env::temp_dir().join(format!(
        "{JOB_DIR_PARENT_NAME}-test-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    ));
}

/// The parent must be ours: a pre-existing directory owned by another user would let that user
/// rename or replace entries under it.
#[cfg(unix)]
fn check_parent_is_ours(parent: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(parent)?;
    if !metadata.is_dir() {
        return Err(io::Error::other(format!(
            "{} exists but is not a directory (a symlink or file is in its place).",
            parent.display()
        )));
    }
    let uid = rustix::process::getuid().as_raw();
    if metadata.uid() != uid {
        return Err(io::Error::other(format!(
            "{} is owned by another user (uid {}); refusing to use it.",
            parent.display(),
            metadata.uid()
        )));
    }
    if metadata.mode() & 0o077 != 0 {
        make_private(parent)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_parent_is_ours(parent: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(parent)?.is_dir() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} exists but is not a directory.",
            parent.display()
        )))
    }
}

/// A fresh private directory for one command, under a parent this process owns
/// (`createJobDir`). Removed when the returned value is dropped.
pub fn create_job_dir_in(parent: &Path) -> io::Result<JobDir> {
    std::fs::create_dir_all(parent)?;
    check_parent_is_ours(parent)?;
    let mut attempts = 0u32;
    let path = loop {
        let candidate = parent.join(format!("{JOB_DIR_PREFIX}{:016x}", rand::random::<u64>()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && attempts < 16 => {
                attempts += 1;
            }
            Err(err) => return Err(err),
        }
    };
    let job = JobDir {
        home: path.join(JOB_HOME_DIR_NAME),
        path,
    };
    make_private(&job.path)?;
    std::fs::create_dir(&job.home)?;
    make_private(&job.home)?;
    Ok(job)
}

/// Remove every job directory a previous life of the agent left behind (`sweepOrphanedJobDirs`).
pub fn sweep_orphaned_job_dirs_in(parent: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(JOB_DIR_PREFIX))
        })
        .filter(|entry| std::fs::remove_dir_all(entry.path()).is_ok())
        .count()
}

/// What one spawned program did, before any formatting (`SandboxCapture`).
#[derive(Debug, Clone, Default)]
pub struct SandboxCapture {
    /// NUL-replaced, NOT redacted.
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub exit_code: Option<i32>,
    /// The program ended on a signal (and not by our timeout).
    pub signaled: bool,
    /// The sandbox killed it when the time budget ran out.
    pub timed_out: bool,
    /// The program could not be started; `true` with it when it was not found.
    pub spawn_error: Option<(bool, String)>,
    /// The job directory could not be prepared; nothing was started.
    pub setup_error: Option<String>,
}

/// One command to run (`SandboxCaptureRequest`).
#[derive(Debug, Clone)]
pub struct SandboxRequest {
    /// A bare program name (looked up on the PATH the environment names) or an absolute path.
    pub binary: String,
    /// The arguments, exactly as they reach the program.
    pub args: Vec<String>,
    /// Directories made private inside the job directory before the program starts.
    pub private_dirs: Vec<String>,
    pub timeout: Duration,
    pub max_output_bytes: usize,
}

/// What the environment of one command is built from: its job directory and the private
/// directories made in it, by name.
#[derive(Debug)]
pub struct JobPaths<'a> {
    pub job: &'a JobDir,
    pub private_dirs: Vec<(String, PathBuf)>,
}

impl JobPaths<'_> {
    /// A private directory made for this command, by the name it was asked under.
    pub fn private_dir(&self, name: &str) -> Option<&Path> {
        self.private_dirs
            .iter()
            .find(|(asked, _)| asked == name)
            .map(|(_, path)| path.as_path())
    }
}

/// The start of a program's stdout: what comes after the piece that reaches `max_bytes` is
/// dropped.
struct StdoutHead {
    kept: Vec<u8>,
    max_bytes: usize,
    truncated: bool,
}

impl StdoutHead {
    fn push(&mut self, piece: &[u8]) {
        if self.kept.len() < self.max_bytes {
            self.kept.extend_from_slice(piece);
        } else {
            self.truncated = true;
        }
    }
}

/// Hands each piece of `pipe` to `keep` as it comes, to the pipe's end. What came before the
/// reading is given up stays kept.
async fn read_pieces(pipe: Option<impl AsyncRead + Unpin>, mut keep: impl FnMut(&[u8])) {
    let Some(mut pipe) = pipe else { return };
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(read) => keep(chunk.get(..read).unwrap_or_default()),
        }
    }
}

/// Kill the program and anything it forked: its whole process group.
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|id| i32::try_from(id).ok()) {
        if let Some(group) = rustix::process::Pid::from_raw(pid) {
            if rustix::process::kill_process_group(group, rustix::process::Signal::KILL).is_ok() {
                return;
            }
        }
    }
    let _ = child.start_kill();
}

/// Waits for the program to end, and kills it when `limit` runs out: how it ended, and whether
/// it was killed.
async fn await_end(child: &mut Child, limit: Duration) -> (Option<ExitStatus>, bool) {
    if let Ok(status) = tokio::time::timeout(limit, child.wait()).await {
        return (status.ok(), false);
    }
    kill_group(child);
    let status = tokio::time::timeout(KILL_SETTLE, child.wait()).await;
    (status.ok().and_then(Result::ok), true)
}

/// A program that is ended with whatever it forked when the agent gives it up, as when the agent
/// stops.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It has no id any more once it has ended.
        if self.0.id().is_some() {
            kill_group(&mut self.0);
        }
    }
}

/// Spawn the program in a fresh job directory under `parent` with exactly the environment
/// `build_env` returns, and collect what it did, unformatted and unredacted (`capture`). Never
/// fails: whatever goes wrong is in the capture. The job directory is removed before it returns.
pub async fn capture_in(
    parent: &Path,
    request: &SandboxRequest,
    build_env: impl FnOnce(&JobPaths<'_>) -> Vec<(String, String)>,
) -> SandboxCapture {
    let prepare = |paths: &JobPaths<'_>| Ok((request.args.clone(), build_env(paths)));
    capture_prepared_in(parent, request, prepare).await
}

/// [`capture_in`] for a program that reads files made for it: `prepare` writes them into the job
/// directory and returns the arguments, in place of the request's, and the environment.
pub(crate) async fn capture_prepared_in(
    parent: &Path,
    request: &SandboxRequest,
    prepare: impl FnOnce(&JobPaths<'_>) -> io::Result<(Vec<String>, Vec<(String, String)>)>,
) -> SandboxCapture {
    let job = match create_job_dir_in(parent) {
        Ok(job) => job,
        Err(err) => {
            return SandboxCapture {
                setup_error: Some(err.to_string()),
                ..SandboxCapture::default()
            }
        }
    };
    let mut private_dirs = Vec::new();
    for name in &request.private_dirs {
        match job.private_dir(name) {
            Ok(path) => private_dirs.push((name.clone(), path)),
            Err(err) => {
                return SandboxCapture {
                    setup_error: Some(err.to_string()),
                    ..SandboxCapture::default()
                }
            }
        }
    }
    let paths = JobPaths {
        job: &job,
        private_dirs,
    };
    let (args, env) = match prepare(&paths) {
        Ok(prepared) => prepared,
        Err(err) => {
            return SandboxCapture {
                setup_error: Some(err.to_string()),
                ..SandboxCapture::default()
            }
        }
    };
    // Closed: the names a caller built, nothing of the agent's own environment.
    let env: Vec<(String, String)> = env
        .into_iter()
        .filter(|(name, _)| !name.is_empty() && !name.contains('='))
        .collect();

    let mut command = Command::new(&request.binary);
    command
        .args(&args)
        .env_clear()
        .envs(env)
        .current_dir(job.home())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Its own process group, so the kill reaches whatever it forked.
    #[cfg(unix)]
    command.process_group(0);

    let mut running = match command.spawn() {
        Ok(child) => Running(child),
        Err(err) => {
            return SandboxCapture {
                spawn_error: Some((err.kind() == io::ErrorKind::NotFound, err.to_string())),
                ..SandboxCapture::default()
            }
        }
    };
    let child = &mut running.0;
    let mut stdout = StdoutHead {
        kept: Vec::new(),
        max_bytes: request.max_output_bytes,
        truncated: false,
    };
    let mut stderr = StderrTail::new(STDERR_MAX_BYTES);
    let (stdout_pipe, stderr_pipe) = (child.stdout.take(), child.stderr.take());
    let (status, timed_out) = {
        let mut reading = pin!(async {
            tokio::join!(
                read_pieces(stdout_pipe, |piece| stdout.push(piece)),
                read_pieces(stderr_pipe, |piece| stderr.push(piece)),
            )
        });
        let limit = request.timeout.max(Duration::from_millis(1));
        let mut ending = pin!(await_end(child, limit));
        let mut is_all_read = false;
        let ended = loop {
            tokio::select! {
                ended = &mut ending => break ended,
                _ = &mut reading, if !is_all_read => is_all_read = true,
            }
        };
        // Whatever still holds the pipes, the result waits for it no longer than the settle
        // time, and has what was printed until then.
        if !is_all_read {
            let _ = tokio::time::timeout(KILL_SETTLE, reading).await;
        }
        ended
    };
    let exit_code = status.and_then(|status| status.code());
    SandboxCapture {
        stdout: replace_nul_characters(&String::from_utf8_lossy(&stdout.kept)),
        stderr: replace_nul_characters(&stderr.text()),
        stdout_truncated: stdout.truncated,
        stderr_truncated: stderr.is_truncated(),
        exit_code,
        signaled: !timed_out && status.is_some() && exit_code.is_none(),
        timed_out,
        spawn_error: None,
        setup_error: None,
    }
}

/// [`capture_in`] under the agent's own parent directory.
pub async fn capture(
    request: &SandboxRequest,
    build_env: impl FnOnce(&JobPaths<'_>) -> Vec<(String, String)>,
) -> SandboxCapture {
    capture_in(&job_dir_parent(), request, build_env).await
}

/// A tool's reason for a failure: the last non-empty stderr line, capped (`lastStderrLine`).
pub fn last_stderr_line(stderr: &str) -> String {
    let last = stderr
        .split('\n')
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default();
    if last.chars().count() > 500 {
        format!("{}...", last.chars().take(500).collect::<String>())
    } else {
        last.to_string()
    }
}

/// How the reason of a program that was stopped at its time limit begins, by which OneUptime
/// knows that it ran (`describeKill`). What it means is for whoever started the program to say:
/// a change goes on without it, and only a reading that heard nothing says that the resource
/// does not answer.
pub fn describe_kill(timeout: Duration) -> String {
    format!("Killed (timeout {}ms)", timeout.as_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn one_tests_sweep_never_removes_another_tests_running_command() -> TestResult {
        // Another test, on a thread of its own, running a command.
        let (ready, running) = std::sync::mpsc::channel();
        let (done, finish) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || -> Result<(), String> {
            let job = create_job_dir_in(&job_dir_parent()).map_err(|err| err.to_string())?;
            ready
                .send(job.path().to_path_buf())
                .map_err(|err| err.to_string())?;
            finish.recv().map_err(|err| err.to_string())?;
            Ok(())
        });
        let others_job = running.recv()?;
        assert_ne!(others_job.parent(), Some(job_dir_parent().as_path()));
        // This test's agent starts, sweeping its parent: an orphan of its own goes, the other
        // test's running command stays.
        let orphan = create_job_dir_in(&job_dir_parent())?;
        let orphan_path = orphan.path().to_path_buf();
        std::mem::forget(orphan);
        assert_eq!(sweep_orphaned_job_dirs_in(&job_dir_parent()), 1);
        assert!(!orphan_path.exists());
        assert!(
            others_job.exists(),
            "another test's running job lost its directory"
        );
        done.send(())?;
        other.join().map_err(|_| "the other test panicked")??;
        assert!(!others_job.exists(), "its own job removed it when it ended");
        Ok(())
    }

    #[test]
    fn the_stderr_tail_keeps_whole_lines_only() {
        let mut tail = StderrTail::new(16);
        tail.push(b"first line that is long\nDB_PASSWORD=Sup3rS3cret\nend\n");
        assert!(tail.is_truncated());
        assert!(!tail.text().contains("WORD=Sup3r"), "{}", tail.text());
        let mut endless = StderrTail::new(8);
        endless.push(&[b'x'; 40]);
        assert_eq!(endless.text(), "");
        endless.push(b"xxxx\nreason\n");
        assert_eq!(endless.text(), "reason\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_sees_only_the_environment_built_for_it() -> TestResult {
        let parent = tempfile::tempdir()?;
        let request = SandboxRequest {
            binary: "/usr/bin/env".to_string(),
            args: Vec::new(),
            private_dirs: vec!["docker-config".to_string()],
            timeout: Duration::from_secs(10),
            max_output_bytes: MAX_OUTPUT_BYTES,
        };
        let captured = capture_in(parent.path(), &request, |paths| {
            vec![
                ("PATH".to_string(), DEFAULT_SPAWN_PATH.to_string()),
                ("HOME".to_string(), paths.job.home().display().to_string()),
                (
                    "DOCKER_CONFIG".to_string(),
                    paths
                        .private_dir("docker-config")
                        .map(|dir| dir.display().to_string())
                        .unwrap_or_default(),
                ),
            ]
        })
        .await;
        assert_eq!(captured.exit_code, Some(0), "{captured:?}");
        let mut names: Vec<&str> = captured
            .stdout
            .lines()
            .filter_map(|line| line.split('=').next())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            vec!["DOCKER_CONFIG", "HOME", "PATH"],
            "{}",
            captured.stdout
        );
        assert!(captured.stdout.contains(JOB_HOME_DIR_NAME));
        // The job directory is gone once the command ends.
        assert_eq!(std::fs::read_dir(parent.path())?.count(), 0);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_runs_too_long_is_killed_with_what_it_forked() -> TestResult {
        let parent = tempfile::tempdir()?;
        let request = SandboxRequest {
            binary: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                "echo started; sleep 30 & sleep 30; echo never".to_string(),
            ],
            private_dirs: Vec::new(),
            timeout: Duration::from_millis(300),
            max_output_bytes: MAX_OUTPUT_BYTES,
        };
        let started = std::time::Instant::now();
        let captured = capture_in(parent.path(), &request, |_| {
            vec![("PATH".to_string(), DEFAULT_SPAWN_PATH.to_string())]
        })
        .await;
        assert!(captured.timed_out);
        // The forked sleep holds no pipe open past the kill.
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(captured.stdout.trim(), "started");
        Ok(())
    }

    /// A program that a command starts in a session of its own outlives it, as a daemon does,
    /// and holds the pipes of the command open.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn what_was_printed_is_kept_whatever_still_holds_the_pipes() -> TestResult {
        let parent = tempfile::tempdir()?;
        let run = |then: &str, limit: Duration| {
            let script = format!("echo printed; echo why >&2; setsid sleep 9 & {then}");
            let request = SandboxRequest {
                binary: "/bin/sh".to_string(),
                args: vec!["-c".to_string(), script],
                private_dirs: Vec::new(),
                timeout: limit,
                max_output_bytes: MAX_OUTPUT_BYTES,
            };
            let parent = parent.path();
            async move {
                capture_in(parent, &request, |_| {
                    vec![("PATH".to_string(), DEFAULT_SPAWN_PATH.to_string())]
                })
                .await
            }
        };
        let started = std::time::Instant::now();
        // One that is stopped at its limit, and one that ends by itself.
        let (stopped, ended) = tokio::join!(
            run("sleep 30", Duration::from_millis(300)),
            run("exit 3", Duration::from_secs(30)),
        );
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{:?}",
            started.elapsed()
        );
        assert_eq!((stopped.timed_out, stopped.exit_code), (true, None));
        assert_eq!((ended.timed_out, ended.exit_code), (false, Some(3)));
        for captured in [stopped, ended] {
            assert_eq!(captured.stdout, "printed\n");
            assert_eq!(captured.stderr, "why\n");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdout_is_capped_while_it_is_read() -> TestResult {
        let parent = tempfile::tempdir()?;
        let request = SandboxRequest {
            binary: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                "head -c 300000 /dev/zero | tr '\\0' 'a'".to_string(),
            ],
            private_dirs: Vec::new(),
            timeout: Duration::from_secs(10),
            max_output_bytes: 1024,
        };
        let captured = capture_in(parent.path(), &request, |_| {
            vec![("PATH".to_string(), DEFAULT_SPAWN_PATH.to_string())]
        })
        .await;
        assert!(captured.stdout_truncated);
        assert!(captured.stdout.len() < 300_000);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_parent_owned_by_someone_else_or_a_missing_binary_is_reported() -> TestResult {
        let parent = tempfile::tempdir()?;
        let missing = capture_in(
            parent.path(),
            &SandboxRequest {
                binary: "/nonexistent/tool".to_string(),
                args: Vec::new(),
                private_dirs: Vec::new(),
                timeout: Duration::from_secs(1),
                max_output_bytes: 1024,
            },
            |_| Vec::new(),
        )
        .await;
        assert!(missing
            .spawn_error
            .as_ref()
            .is_some_and(|(not_found, _)| *not_found));

        // A symlink where the parent should be is never followed.
        let place = tempfile::tempdir()?;
        let link = place.path().join("parent");
        std::os::unix::fs::symlink(parent.path(), &link)?;
        let refused = capture_in(
            &link,
            &SandboxRequest {
                binary: "/bin/true".to_string(),
                args: Vec::new(),
                private_dirs: Vec::new(),
                timeout: Duration::from_secs(1),
                max_output_bytes: 1024,
            },
            |_| Vec::new(),
        )
        .await;
        assert!(refused.setup_error.is_some(), "{refused:?}");
        Ok(())
    }

    #[test]
    fn a_failure_is_told_by_its_last_line_and_a_kill_by_its_limit() {
        assert_eq!(
            last_stderr_line("warning\n\nError: no such container\n  \n"),
            "Error: no such container"
        );
        assert_eq!(
            describe_kill(Duration::from_millis(500)),
            "Killed (timeout 500ms)"
        );
    }
}
