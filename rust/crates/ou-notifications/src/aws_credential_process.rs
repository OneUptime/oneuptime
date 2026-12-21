//! A profile's `credential_process`, run as Node's `AwsCredentialProcess` ran it: one program, named
//! by its full path, with its arguments and no shell, for at most half a minute. What it writes to
//! stderr is never read.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt as _;

use crate::aws_credentials::AwsEnvironment;

/// How long a program may take.
pub const CREDENTIAL_PROCESS_TIMEOUT: Duration = Duration::from_secs(30);
/// The most a program may print: credentials are a few hundred bytes.
pub const MAX_CREDENTIAL_PROCESS_OUTPUT: usize = 64 * 1024;

/// What only a shell reads, outside quotes.
const SHELL_OPERATORS: &str = "|&;<>()$`*?[]{}";
/// What only a shell reads, in double quotes.
const DOUBLE_QUOTE_EXPANSIONS: &str = "$`";
/// What a backslash escapes in double quotes.
const DOUBLE_QUOTE_ESCAPES: &str = "\"\\$`";

fn is_control(character: char) -> bool {
    (character < ' ' && character != '\t') || character == '\u{7f}'
}

fn operator_problem(character: char, place: &str) -> String {
    format!(
        "it holds {character} {place}, which only a shell reads, and OneUptime runs the program with no shell. Name one program and its arguments, quote a {character} that is part of one in single quotes, or put what needs a shell in a script and name the script"
    )
}

/// The words of a `credential_process`, the program first, or why it is not one program.
pub fn split_command_line(line: &str) -> Result<Vec<String>, String> {
    const CONTROL: &str = "it holds a control character";
    let mut words: Vec<String> = Vec::new();
    // The word being read: `None` between words, for a quoted empty word is one.
    let mut current: Option<String> = None;
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        if is_control(character) {
            return Err(CONTROL.to_string());
        }
        match character {
            ' ' | '\t' => words.extend(current.take()),
            '\'' => {
                let word = current.get_or_insert_default();
                loop {
                    match characters.next() {
                        Some('\'') => break,
                        Some(quoted) => word.push(quoted),
                        None => return Err("a ' in it is never closed".to_string()),
                    }
                }
            }
            '"' => {
                let word = current.get_or_insert_default();
                loop {
                    match characters.next() {
                        Some('"') => break,
                        Some(quoted) if is_control(quoted) => return Err(CONTROL.to_string()),
                        Some('\\') => {
                            match characters.next_if(|next| DOUBLE_QUOTE_ESCAPES.contains(*next)) {
                                Some(escaped) => word.push(escaped),
                                None => word.push('\\'),
                            }
                        }
                        Some(quoted) if DOUBLE_QUOTE_EXPANSIONS.contains(quoted) => {
                            return Err(operator_problem(quoted, "in double quotes"))
                        }
                        Some(quoted) => word.push(quoted),
                        None => return Err("a \" in it is never closed".to_string()),
                    }
                }
            }
            '\\' => match characters.next() {
                Some(escaped) => current.get_or_insert_default().push(escaped),
                None => return Err("it ends with a backslash".to_string()),
            },
            _ if SHELL_OPERATORS.contains(character) => {
                return Err(operator_problem(character, "outside quotes"))
            }
            '~' if current.is_none() => {
                return Err(operator_problem(character, "at the start of a word"))
            }
            _ => current.get_or_insert_default().push(character),
        }
    }
    words.extend(current);
    match words.first() {
        None => Err("it is empty".to_string()),
        Some(program) if program.is_empty() => {
            Err("its first word, the program, is empty".to_string())
        }
        Some(_) => Ok(words),
    }
}

/// What became of a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessOutcome {
    /// It ended by itself, with this code, having printed this.
    Exited {
        /// Its exit code.
        code: i32,
        /// What it printed.
        stdout: String,
    },
    /// A signal stopped it.
    Killed {
        /// The signal's name.
        signal: String,
    },
    /// It could not be started.
    NotStarted {
        /// Node's code for why (`ENOENT`, `EACCES`).
        reason: String,
    },
    /// It was stopped for taking too long.
    TimedOut,
    /// It was stopped for printing too much.
    TooMuchOutput,
}

/// Runs `program` in a process group of its own, so that what it starts is stopped with it.
pub async fn run_program(
    program: &str,
    args: &[String],
    env: &AwsEnvironment,
    timeout: Duration,
) -> ProcessOutcome {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    if let AwsEnvironment::Given(variables) = env {
        command.env_clear().envs(variables);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return ProcessOutcome::NotStarted {
                reason: crate::voice_sms::node_error_code(&error)
                    .map_or_else(|| "it could not be run".to_string(), str::to_string),
            }
        }
    };
    let mut printed = Vec::new();
    let mut pipe = child.stdout.take();
    let reading = async {
        if let Some(pipe) = &mut pipe {
            let mut limited = pipe.take(MAX_CREDENTIAL_PROCESS_OUTPUT as u64 + 1);
            // What cannot be read was not printed.
            let _ = limited.read_to_end(&mut printed).await;
        }
        printed.len() <= MAX_CREDENTIAL_PROCESS_OUTPUT
    };
    let deadline = tokio::time::Instant::now() + timeout;
    match tokio::time::timeout_at(deadline, reading).await {
        Ok(true) => {}
        Ok(false) => {
            stop(&mut child).await;
            return ProcessOutcome::TooMuchOutput;
        }
        Err(_) => {
            stop(&mut child).await;
            return ProcessOutcome::TimedOut;
        }
    }
    let status = match tokio::time::timeout_at(deadline, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(_)) => {
            return ProcessOutcome::Killed {
                signal: "a signal".to_string(),
            }
        }
        Err(_) => {
            stop(&mut child).await;
            return ProcessOutcome::TimedOut;
        }
    };
    match status.code() {
        Some(code) => ProcessOutcome::Exited {
            code,
            stdout: String::from_utf8_lossy(&printed).into_owned(),
        },
        None => ProcessOutcome::Killed {
            signal: signal_name(status),
        },
    }
}

/// Stops a program and everything it started: they share its process group, whose id is its own.
async fn stop(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(group) = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(rustix::process::Pid::from_raw)
    {
        // A group that is already gone needs no stopping.
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    let _ = child.kill().await;
}

#[cfg(unix)]
fn signal_name(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt as _;
    let name = match status.signal() {
        Some(1) => "SIGHUP",
        Some(2) => "SIGINT",
        Some(3) => "SIGQUIT",
        Some(4) => "SIGILL",
        Some(6) => "SIGABRT",
        Some(7) => "SIGBUS",
        Some(8) => "SIGFPE",
        Some(9) => "SIGKILL",
        Some(11) => "SIGSEGV",
        Some(13) => "SIGPIPE",
        Some(14) => "SIGALRM",
        Some(15) => "SIGTERM",
        _ => "a signal",
    };
    name.to_string()
}

#[cfg(not(unix))]
fn signal_name(_: std::process::ExitStatus) -> String {
    "a signal".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_command_is_split_into_words_as_a_shell_would() {
        for (line, words) in [
            ("/bin/a", vec!["/bin/a"]),
            (
                "/bin/a  --x\t'it is $5' \"a \\\"b\\\" \\\\ \\n\" c\\ d",
                vec!["/bin/a", "--x", "it is $5", "a \"b\" \\ \\n", "c d"],
            ),
            ("/bin/a '' \"\"", vec!["/bin/a", "", ""]),
            ("/bin/a x~y b'c'd", vec!["/bin/a", "x~y", "bcd"]),
        ] {
            assert_eq!(
                split_command_line(line),
                Ok(words.into_iter().map(str::to_string).collect()),
                "{line}"
            );
        }
    }

    #[test]
    fn what_only_a_shell_reads_is_refused() {
        for (line, problem) in [
            ("", "it is empty"),
            (" \t", "it is empty"),
            ("'' a", "its first word, the program, is empty"),
            ("/bin/a 'b", "a ' in it is never closed"),
            ("/bin/a \"b", "a \" in it is never closed"),
            ("/bin/a \\", "it ends with a backslash"),
            ("/bin/a \u{1}", "it holds a control character"),
            ("/bin/a \"\n\"", "it holds a control character"),
        ] {
            assert_eq!(
                split_command_line(line),
                Err(problem.to_string()),
                "{line:?}"
            );
        }
        for (line, start) in [
            ("/bin/a | /bin/b", "it holds | outside quotes, which"),
            (
                "/bin/a \"$HOME\"",
                "it holds $ in double quotes, which only",
            ),
            ("~/bin/a", "it holds ~ at the start of a word, which"),
        ] {
            let problem = split_command_line(line).err().unwrap_or_default();
            assert!(problem.starts_with(start), "{line}: {problem}");
        }
    }

    async fn run(script: &str, timeout: Duration) -> ProcessOutcome {
        run_program(
            "/bin/sh",
            &["-c".to_string(), script.to_string()],
            &AwsEnvironment::Given([("GREETING".to_string(), "hello".to_string())].into()),
            timeout,
        )
        .await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_program_is_run_with_the_given_environment_and_its_stderr_is_dropped() {
        assert_eq!(
            run(
                "echo no >&2; printf '%s %s' \"$GREETING\" \"$HOME\"",
                CREDENTIAL_PROCESS_TIMEOUT
            )
            .await,
            ProcessOutcome::Exited {
                code: 0,
                stdout: "hello ".to_string()
            }
        );
        assert_eq!(
            run("exit 3", CREDENTIAL_PROCESS_TIMEOUT).await,
            ProcessOutcome::Exited {
                code: 3,
                stdout: String::new()
            }
        );
        assert_eq!(
            run("kill -TERM $$", CREDENTIAL_PROCESS_TIMEOUT).await,
            ProcessOutcome::Killed {
                signal: "SIGTERM".to_string()
            }
        );
        assert_eq!(
            run_program(
                "/nowhere/at/all",
                &[],
                &AwsEnvironment::Process,
                CREDENTIAL_PROCESS_TIMEOUT
            )
            .await,
            ProcessOutcome::NotStarted {
                reason: "ENOENT".to_string()
            }
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_program_that_runs_on_or_prints_on_is_stopped_with_what_it_started() -> TestResult {
        let dir = tempfile::tempdir()?;
        let pid_file = dir.path().join("child.pid");
        let left = dir.path().join("left");
        let script = format!(
            "(sleep 30; echo still here > {}) & echo $! > {}; wait",
            left.to_string_lossy(),
            pid_file.to_string_lossy(),
        );
        assert_eq!(
            run(&script, Duration::from_millis(300)).await,
            ProcessOutcome::TimedOut
        );
        assert_eq!(
            run("yes", CREDENTIAL_PROCESS_TIMEOUT).await,
            ProcessOutcome::TooMuchOutput
        );
        let child_pid = std::fs::read_to_string(&pid_file)?.trim().to_string();
        assert!(!child_pid.is_empty(), "background child wrote its pid");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let still_alive = tokio::process::Command::new("kill")
                .args(["-0", &child_pid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await
                .is_ok_and(|status| status.success());
            if !still_alive {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "what the program started (pid {child_pid}) ran on after timeout"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!left.exists(), "what the program started ran on");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn signal_names_map_every_known_unix_signal_and_unknown_fallback() {
        for (sig, expected) in [
            (1, "SIGHUP"),
            (2, "SIGINT"),
            (3, "SIGQUIT"),
            (4, "SIGILL"),
            (6, "SIGABRT"),
            (7, "SIGBUS"),
            (8, "SIGFPE"),
            (9, "SIGKILL"),
            (11, "SIGSEGV"),
            (13, "SIGPIPE"),
            (14, "SIGALRM"),
            (15, "SIGTERM"),
            (99, "a signal"),
        ] {
            let status = std::process::ExitStatus::from_raw(sig);
            assert_eq!(signal_name(status), expected);
        }
        assert_eq!(
            signal_name(std::process::ExitStatus::from_raw(0)),
            "a signal"
        );
    }
}
