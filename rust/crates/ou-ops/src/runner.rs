//! The commands ou-ops runs (docker, pg_dump, df, ...), through a trait the
//! tests replace, so that no test runs Docker against a real install.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::Stdio;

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
        Output::File(path) => match File::create(path) {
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
    if let (Input::Bytes(bytes), Some(mut stdin)) = (&command.stdin, child.stdin.take()) {
        // A command that stops reading early is told so by its exit status.
        let _ = stdin.write_all(bytes);
    }
    child
        .wait_with_output()
        .map_or_else(not_run_because, finished_of)
}

fn finished_of(output: std::process::Output) -> Finished {
    Finished {
        status: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        error: None,
    }
}
