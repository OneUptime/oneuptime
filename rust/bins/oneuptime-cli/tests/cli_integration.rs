//! Integration tests for `oneuptime-cli`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

#[test]
fn oneuptime_cli_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-cli");
    assert!(std::process::Command::new(bin)
        .arg("info")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .arg("nope")
        .output()?
        .status
        .success());
    Ok(())
}

/// REGRESSION (#14472, finding 12): a `*_FILE` variable naming a file that cannot be read
/// made every command exit 1; `packages/CLI` reads no such variable.
#[test]
fn a_secret_file_that_cannot_be_read_changes_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_oneuptime-cli"))
        .env("DATABASE_PASSWORD_FILE", "/nonexistent/secret")
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret")
        .arg("version")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)?,
        format!("{}\n", env!("CARGO_PKG_VERSION"))
    );
    Ok(())
}

/// REGRESSION (#14472, finding 12): `incident list --all | head` printed a panic and
/// exited 101 once `head` had gone; what is not read is lost quietly.
#[test]
fn output_nobody_reads_is_lost_quietly() -> Result<(), Box<dyn std::error::Error>> {
    // A pipe whose reading end is closed before the command writes anything.
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_oneuptime-cli"))
        .arg("version")
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(String::from_utf8(output.stderr)?, "");
    Ok(())
}

/// A fresh home folder for one test under the system temp folder, removed again when dropped.
struct TempHome(PathBuf);

impl TempHome {
    fn new(test: &str) -> std::io::Result<Self> {
        let path =
            std::env::temp_dir().join(format!("oneuptime-cli-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The binary with only `HOME` set. The coverage tools' `LLVM_PROFILE_FILE`, when set, is
/// passed on so the run is still measured.
fn cli(home: &TempHome) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oneuptime-cli"));
    command
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| name == "LLVM_PROFILE_FILE"))
        .env("HOME", &home.0);
    command
}

/// Runs the binary with `stdin` piped in, and its output captured.
fn run_with_stdin(home: &TempHome, stdin: &[u8], args: &[&str]) -> std::io::Result<Output> {
    let mut command = cli(home);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    // Closing the pipe after writing ends the child's stdin.
    let mut pipe = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
    pipe.write_all(stdin)?;
    drop(pipe);
    child.wait_with_output()
}

/// Reads a request to its end.
fn read_request(connection: &TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(connection);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end().to_ascii_lowercase();
        if line.is_empty() {
            return reader.read_exact(&mut vec![0; length]);
        }
        if let Some(value) = line.strip_prefix("content-length: ") {
            length = value.parse().unwrap_or(0);
        }
    }
}

/// The address of a server that answers every request with `body`.
fn server_answering(content_type: &str, body: &str) -> std::io::Result<String> {
    let server = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", server.local_addr()?);
    let answer = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    std::thread::spawn(move || -> std::io::Result<()> {
        for connection in server.incoming() {
            let mut connection = connection?;
            read_request(&connection)?;
            connection.write_all(answer.as_bytes())?;
        }
        Ok(())
    });
    Ok(url)
}

const LOGIN_FROM_STDIN: &[&str] = &[
    "login",
    "--api-key-stdin",
    "--skip-verify",
    "--url",
    "https://oneuptime.example",
];

#[test]
fn login_saves_the_api_key_piped_to_stdin() -> Result<(), Box<dyn std::error::Error>> {
    let home = TempHome::new("login-stdin")?;
    let out = run_with_stdin(&home, b"piped-api-key-123456\n", LOGIN_FROM_STDIN)?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout)?,
        "Logged in successfully. Context \"default\" is now active.\n"
    );
    let config = std::fs::read_to_string(home.0.join(".oneuptime").join("config.json"))?;
    assert!(
        config.contains("\"apiKey\": \"piped-api-key-123456\""),
        "{config}"
    );
    Ok(())
}

/// `readStdinTrimmed` reads standard input as UTF-8, each byte that is not as U+FFFD, and
/// trims it: what is left is the key.
#[test]
fn login_reads_stdin_that_is_not_text_with_replacement_characters(
) -> Result<(), Box<dyn std::error::Error>> {
    let home = TempHome::new("login-binary-stdin")?;
    let out = run_with_stdin(&home, &[b' ', 0xff, b'k', 0xfe, b'\n'], LOGIN_FROM_STDIN)?;
    assert_eq!(out.status.code(), Some(0));
    let config = std::fs::read_to_string(home.0.join(".oneuptime").join("config.json"))?;
    assert!(
        config.contains("\"apiKey\": \"\u{fffd}k\u{fffd}\""),
        "{config}"
    );
    Ok(())
}

#[test]
fn login_refuses_stdin_with_no_key() -> Result<(), Box<dyn std::error::Error>> {
    let home = TempHome::new("login-blank-stdin")?;
    let out = run_with_stdin(&home, b" \t\n", LOGIN_FROM_STDIN)?;
    // A missing API key is an authentication error (exit code 2).
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(out.stderr)?,
        "Authentication error: API key is required. Run `oneuptime login` interactively, pass --api-key-stdin, or set ONEUPTIME_API_KEY.\nFind the key in Project Settings → Advanced → API Keys by how it ends, and check its Expires date there. A key is shown only once: if you no longer have it, reset it there. Then run `oneuptime login` again, or set ONEUPTIME_API_KEY.\n"
    );
    assert!(!home.0.join(".oneuptime").join("config.json").exists());
    Ok(())
}

/// REGRESSION (#18515): standard output got one empty line more than a file.
#[test]
fn a_csv_on_standard_output_is_the_one_that_file_writes() -> Result<(), Box<dyn std::error::Error>>
{
    let csv = "BilledCost,ServiceName\r\n1.50,\"Compute, EU\"\r\n";
    let home = TempHome::new("csv")?;
    let url = server_answering("text/csv; charset=utf-8", csv)?;
    let run = |tokens: &[&str]| {
        let mut command = cli(&home);
        command
            .args(tokens)
            .args(["--url", &url, "--api-key", "key"]);
        command.output()
    };
    for tokens in [
        &["cloud-cost", "export"][..],
        &["cloud-cost", "breakdown", "--csv"],
    ] {
        let out = run(tokens)?;
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert_eq!(String::from_utf8(out.stdout)?, csv, "{tokens:?}");
    }
    let file = home.0.join("costs.csv");
    let path = file.to_str().ok_or("not UTF-8")?;
    let out = run(&["cloud-cost", "export", "--file", path])?;
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(std::fs::read_to_string(file)?, csv);
    Ok(())
}

#[cfg(unix)]
#[test]
fn oneuptime_cli_binary_measures_terminal_columns_on_a_pty(
) -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-cli");
    let script = concat!(
        "import os, pty, select, subprocess, sys\n",
        "m, s = pty.openpty()\n",
        "p = subprocess.Popen([sys.argv[1], 'info'], stdin=s, stdout=s, stderr=s)\n",
        "os.close(s)\n",
        "buf = bytearray()\n",
        "while True:\n",
        "    r, _, _ = select.select([m], [], [], 2.0)\n",
        "    if not r:\n",
        "        break\n",
        "    try:\n",
        "        chunk = os.read(m, 4096)\n",
        "    except OSError:\n",
        "        break\n",
        "    if not chunk:\n",
        "        break\n",
        "    buf.extend(chunk)\n",
        "os.close(m)\n",
        "rc = p.wait(timeout=5)\n",
        "sys.stdout.buffer.write(buf)\n",
        "sys.exit(rc)\n",
    );
    let out = Command::new("python3").args(["-c", script, bin]).output()?;
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("oneuptime-cli"), "{text}");
    Ok(())
}

/// How Ctrl-C and SIGTERM end `logs --follow`.
#[cfg(unix)]
mod follow_of_logs {
    use super::{cli, read_request, TempHome};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Two lines as OneUptime answers with them, the newest first.
    const ANSWER: &str = concat!(
        r#"{"data":[{"time":"2026-12-12T12:04:55Z","timeUnixNano":"200","severityText":"ERROR","#,
        r#""primaryEntityId":"svc-1","body":"second"},{"time":"2026-12-12T12:04:50Z","#,
        r#""timeUnixNano":"100","severityText":"INFO","primaryEntityId":"svc-1","body":"first"}]}"#
    );

    /// The same lines as the CLI prints them.
    const PRINTED: &str = "2026-12-12T12:04:50Z [INFO] [svc-1] first\n\
                           2026-12-12T12:04:55Z [ERROR] [svc-1] second\n";

    /// A OneUptime that answers the first `answered` searches for logs and none after them. It
    /// tells of each search that has come.
    fn oneuptime_answering(answered: usize) -> std::io::Result<(String, mpsc::Receiver<()>)> {
        let server = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", server.local_addr()?);
        let (tell, searched) = mpsc::channel();
        std::thread::spawn(move || -> std::io::Result<()> {
            let mut unanswered = Vec::new();
            for nth in 0.. {
                let (mut connection, _) = server.accept()?;
                read_request(&connection)?;
                if nth < answered {
                    let length = ANSWER.len();
                    write!(
                        connection,
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                         content-length: {length}\r\nconnection: close\r\n\r\n{ANSWER}"
                    )?;
                } else {
                    unanswered.push(connection);
                }
                if tell.send(()).is_err() {
                    break;
                }
            }
            Ok(())
        });
        Ok((url, searched))
    }

    /// A follow that runs, and ends with its test at the latest.
    struct Follow(Child);

    impl Drop for Follow {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn ends_at_ctrl_c_and_sigterm_whatever_it_waits_for() -> Result<(), Box<dyn std::error::Error>>
    {
        for signal in ["-INT", "-TERM"] {
            // How many of its searches are answered, the seconds between two, and how many have
            // come when it is told to end. It waits then for its first answer, for its second
            // one, or for the time of its next search.
            for (answered, interval, searches) in [(0, "0.1", 1), (1, "0.1", 2), (1, "3600", 1)] {
                let case = format!("{signal}-{answered}-{interval}");
                let home = TempHome::new(&format!("follow{case}"))?;
                let (url, searched) = oneuptime_answering(answered)?;
                let mut follow = Follow(
                    cli(&home)
                        .args(["logs", "--follow", "--interval", interval, "-o", "table"])
                        .args(["--url", &url, "--api-key", "key"])
                        .stdout(Stdio::piped())
                        .spawn()?,
                );
                let mut output = BufReader::new(follow.0.stdout.take().ok_or("no output")?);
                for _ in 0..searches {
                    searched.recv_timeout(Duration::from_secs(20))?;
                }
                let mut printed = String::new();
                for _ in 0..answered * PRINTED.lines().count() {
                    output.read_line(&mut printed)?;
                }

                let told = Command::new("kill")
                    .args([signal, &follow.0.id().to_string()])
                    .status()?;
                assert!(told.success(), "{case}");
                let limit = Instant::now() + Duration::from_secs(10);
                while follow.0.try_wait()?.is_none() && Instant::now() < limit {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let ended = follow.0.try_wait()?.and_then(|status| status.code());
                assert_eq!(ended, Some(0), "{case}");
                output.read_to_string(&mut printed)?;
                assert_eq!(printed, PRINTED.repeat(answered), "{case}");
            }
        }
        Ok(())
    }
}
