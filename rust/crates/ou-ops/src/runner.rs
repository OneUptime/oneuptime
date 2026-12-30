//! The commands ou-ops runs (docker, pg_dump, df, ...), through a trait the
//! tests replace, so that no test runs Docker against a real install.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What [`Finished::error`] says of a command stopped at its time limit.
pub const TIMED_OUT: &str = "timed-out";

/// How long a command stopped at its time limit has to let go of its output.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// What a command reads on its standard input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Nothing.
    Nothing,
    /// These bytes.
    Bytes(Vec<u8>),
    /// This file.
    File(PathBuf),
}

/// Where a command's standard output goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Kept, with standard error, in [`Finished`].
    Capture,
    /// Into this file; standard error to the operator's terminal.
    File(PathBuf),
    /// Both to the operator's terminal, as a script's commands print.
    Inherit,
}

/// A command to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// The program, found on PATH unless it is a path.
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// Settings added to the environment it inherits.
    pub env: Vec<(String, String)>,
    /// The folder it runs in, or this process's.
    pub cwd: Option<PathBuf>,
    /// Its standard input.
    pub stdin: Input,
    /// Its standard output.
    pub stdout: Output,
    /// How long it may run before it is stopped, as spawnSync's `timeout`; `None` for no limit.
    pub timeout: Option<Duration>,
}

impl Command {
    /// `program` with `args`, its output captured.
    pub fn new<I, S>(program: &str, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            program: program.to_string(),
            args: args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
            cwd: None,
            stdin: Input::Nothing,
            stdout: Output::Capture,
            timeout: None,
        }
    }

    /// With `name=value` in its environment.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.env.push((name.to_string(), value.to_string()));
        self
    }

    /// With these settings in its environment.
    pub fn envs(mut self, settings: &[(String, String)]) -> Self {
        self.env.extend(settings.iter().cloned());
        self
    }

    /// Run in `folder`.
    pub fn cwd(mut self, folder: PathBuf) -> Self {
        self.cwd = Some(folder);
        self
    }

    /// Reading `input`.
    pub fn stdin(mut self, input: Input) -> Self {
        self.stdin = input;
        self
    }

    /// Writing its output to `output`.
    pub fn stdout(mut self, output: Output) -> Self {
        self.stdout = output;
        self
    }

    /// Stopped once it has run for `limit`: it then ends as [`Finished::timed_out`].
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    /// The command as a shell would show it, for messages and fakes.
    pub fn shown(&self) -> String {
        let mut words = vec![self.program.clone()];
        words.extend(self.args.iter().cloned());
        words.join(" ")
    }
}

/// How a command ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Finished {
    /// Its exit status; `None` when it did not run or a signal ended it.
    pub status: Option<i32>,
    /// Its standard output, when captured.
    pub stdout: String,
    /// Its standard error, when captured.
    pub stderr: String,
    /// Why it did not run: `not-found` when there is no such program, else
    /// the error's words.
    pub error: Option<String>,
}

impl Finished {
    /// A command that exited with `status` and printed `stdout`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn exited(status: i32, stdout: &str) -> Self {
        Self {
            status: Some(status),
            stdout: stdout.to_string(),
            ..Self::default()
        }
    }

    /// A command that could not run, for `reason`.
    pub fn not_run(reason: &str) -> Self {
        Self {
            error: Some(reason.to_string()),
            ..Self::default()
        }
    }

    /// A command stopped at its time limit, having printed `stdout` and `stderr` until then.
    pub fn timed_out(stdout: &str, stderr: &str) -> Self {
        Self {
            status: None,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            error: Some(TIMED_OUT.to_string()),
        }
    }

    /// Whether it was stopped at its time limit (spawnSync's `ETIMEDOUT`).
    pub fn did_time_out(&self) -> bool {
        self.error.as_deref() == Some(TIMED_OUT)
    }

    /// Whether it ran and exited with 0.
    pub fn succeeded(&self) -> bool {
        self.error.is_none() && self.status == Some(0)
    }

    /// Its exit status as a script reports it: 127 when it could not run,
    /// 1 when a signal ended it.
    pub fn code(&self) -> i32 {
        match (&self.error, self.status) {
            (Some(_), _) => 127,
            (None, Some(status)) => status,
            (None, None) => 1,
        }
    }
}

/// Runs commands.
pub trait Runner {
    /// Runs `command` to its end.
    fn run(&self, command: &Command) -> Finished;
}

/// The runner of this server's own programs.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, command: &Command) -> Finished {
        run_on_this_server(command)
    }
}

fn not_run_because(error: std::io::Error) -> Finished {
    if error.kind() == ErrorKind::NotFound {
        Finished::not_run("not-found")
    } else {
        Finished::not_run(&error.to_string())
    }
}

fn run_on_this_server(command: &Command) -> Finished {
    let mut process = std::process::Command::new(&command.program);
    process.args(&command.args);
    for (name, value) in &command.env {
        process.env(name, value);
    }
    if let Some(folder) = &command.cwd {
        process.current_dir(folder);
    }
    match &command.stdin {
        Input::Nothing => {
            process.stdin(Stdio::null());
        }
        Input::Bytes(_) => {
            process.stdin(Stdio::piped());
        }
        Input::File(path) => match File::open(path) {
            Ok(file) => {
                process.stdin(file);
            }
            Err(error) => return Finished::not_run(&format!("{}: {error}", path.display())),
        },
    }
    match &command.stdout {
        Output::Capture => {
            process.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        Output::File(path) => match crate::files::create_private_file(path) {
            Ok(file) => {
                process.stdout(file).stderr(Stdio::inherit());
            }
            Err(error) => return Finished::not_run(&format!("{}: {error}", path.display())),
        },
        Output::Inherit => {
            process.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        }
    }
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => return not_run_because(error),
    };
    let stdin_feeder = match (&command.stdin, child.stdin.take()) {
        (Input::Bytes(bytes), Some(mut stdin)) => {
            let owned = bytes.clone();
            Some(std::thread::spawn(move || {
                // A command that stops reading early is told so by its exit status.
                let _ = stdin.write_all(&owned);
            }))
        }
        _ => None,
    };
    let result = match command.timeout {
        Some(limit) => wait_at_most(child, limit),
        None => child
            .wait_with_output()
            .map_or_else(not_run_because, finished_of),
    };
    if let Some(feeder) = stdin_feeder {
        let _ = feeder.join();
    }
    result
}

/// What a pipe of a child gave, read on a thread of its own so that neither
/// pipe fills and stops the child.
struct Drained {
    read: Arc<Mutex<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
}

impl Drained {
    fn of<R: Read + Send + 'static>(pipe: Option<R>) -> Self {
        let read = Arc::new(Mutex::new(Vec::new()));
        let reader = pipe.map(|mut pipe| {
            let kept = Arc::clone(&read);
            std::thread::spawn(move || {
                let mut chunk = [0_u8; 8192];
                while let Ok(count) = pipe.read(&mut chunk) {
                    if count == 0 {
                        break;
                    }
                    if let Ok(mut read) = kept.lock() {
                        read.extend_from_slice(&chunk[..count]);
                    }
                }
            })
        });
        Self { read, reader }
    }

    /// What it read, once the pipe closed or `until` passed: a program the
    /// child started may hold the pipe open after the child ended.
    fn text(mut self, until: Instant) -> String {
        if let Some(reader) = self.reader.take() {
            while !reader.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            if reader.is_finished() {
                let _ = reader.join();
            }
        }
        let read = self
            .read
            .lock()
            .map(|read| read.clone())
            .unwrap_or_default();
        String::from_utf8_lossy(&read).into_owned()
    }
}

/// Waits for `child` at most `limit`, as spawnSync's `timeout` does: past it
/// the child is killed, and ends as [`Finished::timed_out`] with what it
/// printed until then.
fn wait_at_most(mut child: Child, limit: Duration) -> Finished {
    let stdout = Drained::of(child.stdout.take());
    let stderr = Drained::of(child.stderr.take());
    let until = Instant::now() + limit;
    let mut pause = Duration::from_millis(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= until => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => {
                std::thread::sleep(pause.min(until.saturating_duration_since(Instant::now())));
                pause = (pause * 2).min(Duration::from_millis(100));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return not_run_because(error);
            }
        }
    };
    let read_until = Instant::now() + OUTPUT_GRACE;
    let (stdout, stderr) = (stdout.text(read_until), stderr.text(read_until));
    match status {
        Some(status) => Finished {
            status: status.code(),
            stdout,
            stderr,
            error: None,
        },
        None => Finished::timed_out(&stdout, &stderr),
    }
}

fn finished_of(output: std::process::Output) -> Finished {
    Finished {
        status: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        error: None,
    }
}
