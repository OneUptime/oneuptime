//! What a process prints while nobody reads it, as in a container whose node is too busy to keep
//! its log (#18362). Each is this test binary run again, as its output is the process's own.

use axum::routing::get;
use axum::Router;
use ou_runtime::printing::{self, print, print_last};
use ou_runtime::{
    app_metrics, build_runtime_router, faults, init_tracing_with_collector, LogOutput, LogStream,
    RuntimeState,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Set for the process a test starts: what it is to do.
const ROLE: &str = "OU_TEST_PRINTING_PROCESS";

/// The port a server is to answer on.
const PORT: &str = "OU_TEST_PRINTING_PORT";

/// How many lines the server logs at `/logs`, each before a text of 64 KiB: more than may wait
/// to be printed, and far more than a pipe takes.
const LINES: usize = 200;

/// Longer than anything here takes.
const LIMIT: Duration = Duration::from_secs(60);

/// Runs `test` of this module again, as `role`.
fn run_as(test: &str, role: &str) -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", &format!("printing::{test}"), "--nocapture"])
        .env(ROLE, role);
    Ok(command)
}

fn is_role(role: &str) -> bool {
    std::env::var(ROLE).is_ok_and(|set| set == role)
}

/// Prints and logs as a server does.
fn start_log() {
    printing::start_thread();
    let output = LogOutput {
        service: "api",
        json: false,
        stream: LogStream::Stdout,
    };
    init_tracing_with_collector(output, "info", None);
}

/// Ends a process that a test gives up on.
struct Running(Child);

impl Running {
    /// How it ended, by itself.
    fn ended(&mut self) -> std::io::Result<ExitStatus> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            if started.elapsed() > LIMIT {
                return Err(std::io::Error::other("the process does not end"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn index_out_of_bounds() -> &'static str {
    let nothing: Vec<&'static str> = Vec::new();
    nothing[0]
}

/// A server that does all its work on one thread, the one it logs on.
fn serve() -> TestResult {
    faults::stop_on_panic();
    faults::keep_running();
    start_log();
    let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    state.gate().open();
    let stop = Arc::new(Notify::new());
    let stopped = Arc::clone(&stop);
    let logs = || async {
        let long = "x".repeat(64 * 1024);
        for number in 1..=LINES {
            tracing::info!("line {number}");
            print(LogStream::Stdout, &long);
        }
        "logged"
    };
    let read = || async {
        tracing::info!("read again");
        app_metrics::prometheus_text()
    };
    let stops = move || {
        stop.notify_one();
        std::future::ready("stops")
    };
    let routes = Router::new()
        .route("/logs", get(logs))
        .route("/panics", get(|| async { index_out_of_bounds() }))
        .route("/read", get(read))
        .route("/stop", get(stops));
    let port: u16 = std::env::var(PORT)?.parse()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
            axum::serve(listener, build_runtime_router(state, routes))
                .with_graceful_shutdown(async move { stopped.notified().await })
                .await
        })?;
    print_last(LogStream::Stdout, "the server has ended");
    // Not to the end of the test, which prints too.
    printing::exit(0)
}

/// The whole answer to `path`.
fn ask(port: u16, path: &str) -> std::io::Result<String> {
    let mut asks = TcpStream::connect(("127.0.0.1", port))?;
    asks.set_read_timeout(Some(LIMIT))?;
    write!(
        asks,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    asks.read_to_string(&mut answer)?;
    Ok(answer)
}

#[test]
fn a_server_whose_log_nobody_reads_goes_on_and_says_what_its_log_lacks() -> TestResult {
    const TEST: &str = "a_server_whose_log_nobody_reads_goes_on_and_says_what_its_log_lacks";
    if is_role("server") {
        return serve();
    }
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let (output, prints) = std::io::pipe()?;
    let mut server = Running(
        run_as(TEST, "server")?
            .env(PORT, port.to_string())
            .stdout(prints.try_clone()?)
            .stderr(prints)
            .spawn()?,
    );
    let started = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(started.elapsed() < LIMIT, "the server does not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Nobody reads what it prints, and it answers.
    assert!(ask(port, "/logs")?.ends_with("logged"));
    assert!(ask(port, "/status/live")?.starts_with("HTTP/1.1 200 "));
    assert!(ask(port, "/panics")?.starts_with("HTTP/1.1 500 "));
    assert!(ask(port, "/status/live")?.starts_with("HTTP/1.1 200 "));

    // Once it is read, the log has the lines that could wait, in their order, and says how many
    // it lacks.
    let (reads, printed) = mpsc::channel();
    std::thread::spawn(move || {
        BufReader::new(output)
            .lines()
            .map_while(Result::ok)
            .all(|line| reads.send(line).is_ok())
    });
    let (mut numbers, mut long) = (Vec::new(), 0);
    let missing = loop {
        let line = printed.recv_timeout(LIMIT)?;
        if let Some((_, missing)) = line.split_once(" missing_lines=") {
            assert!(line.contains(" WARN Lines are missing here "), "{line}");
            break missing.parse::<usize>()?;
        }
        if let Some((_, number)) = line.split_once(" INFO line ") {
            numbers.push(number.parse::<usize>()?);
        } else if line.starts_with("xxxx") {
            long += 1;
        }
    };
    let in_order: Vec<usize> = (1..=numbers.len()).collect();
    assert_eq!(numbers, in_order);
    // What the panic had it print is missing too.
    assert!(
        numbers.len() + long + missing > 2 * LINES,
        "{} and {long} printed, {missing} missing",
        numbers.len()
    );
    // Its metrics count them too, and it goes on logging, to its last line.
    let metrics = ask(port, "/read")?;
    let counted = format!("\noneuptime_log_dropped_count_total {missing}\n");
    assert!(metrics.contains(&counted), "{missing}: {metrics}");
    ask(port, "/stop")?;
    let rest: Vec<String> = std::iter::from_fn(|| printed.recv_timeout(LIMIT).ok()).collect();
    assert!(
        rest.iter().any(|line| line.ends_with(" INFO read again")),
        "{rest:?}"
    );
    assert_eq!(
        rest.last().map(String::as_str),
        Some("the server has ended"),
        "{rest:?}"
    );
    assert!(server.ended()?.success());
    Ok(())
}

#[test]
fn a_process_ends_once_all_it_said_is_printed() -> TestResult {
    const TEST: &str = "a_process_ends_once_all_it_said_is_printed";
    if is_role("ends") {
        start_log();
        for number in 1..=2000 {
            tracing::info!("line {number}");
        }
        print_last(LogStream::Stderr, "why it ended");
        printing::exit(3);
    }
    let (mut output, prints) = std::io::pipe()?;
    let mut process = Running(
        run_as(TEST, "ends")?
            .stdout(prints.try_clone()?)
            .stderr(prints)
            .spawn()?,
    );
    let mut printed = String::new();
    output.read_to_string(&mut printed)?;
    assert_eq!(process.ended()?.code(), Some(3), "{printed}");
    let numbers: Vec<&str> = printed
        .lines()
        .filter_map(|line| line.split_once(" INFO line "))
        .map(|(_, number)| number)
        .collect();
    let all: Vec<String> = (1..=2000).map(|number| number.to_string()).collect();
    assert_eq!(numbers, all);
    assert_eq!(printed.lines().last(), Some("why it ended"));
    Ok(())
}

#[test]
fn a_process_whose_output_nobody_reads_ends_too() -> TestResult {
    const TEST: &str = "a_process_whose_output_nobody_reads_ends_too";
    if is_role("exits") || is_role("panics") {
        faults::stop_on_panic();
        start_log();
        print(LogStream::Stdout, &"x".repeat(1024 * 1024));
        if is_role("panics") {
            index_out_of_bounds();
        }
        print_last(LogStream::Stderr, "why it ended");
        printing::exit(3);
    }
    for (role, code) in [("exits", Some(3)), ("panics", None)] {
        let mut process = Running(
            run_as(TEST, role)?
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?,
        );
        let ended = process.ended()?;
        assert!(!ended.success(), "{role}: {ended}");
        assert_eq!(ended.code(), code, "{role}: {ended}");
    }
    Ok(())
}

#[test]
fn a_program_says_what_it_panicked_with_before_it_ends() -> TestResult {
    const TEST: &str = "a_program_says_what_it_panicked_with_before_it_ends";
    if is_role("program") {
        faults::stop_on_panic();
        start_log();
        tracing::info!("the last line");
        let counts = std::thread::Builder::new().name("counts".to_string());
        let _ = counts.spawn(index_out_of_bounds)?.join();
        println!("still running");
        return Ok(());
    }
    let ended = run_as(TEST, "program")?.output()?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    let said = String::from_utf8_lossy(&ended.stderr);
    assert!(!ended.status.success(), "{printed}{said}");
    assert!(printed.contains(" INFO the last line\n"), "{printed}");
    assert!(!printed.contains("still running"), "{printed}");
    assert!(
        said.contains("thread 'counts' panicked at ") && said.contains("index out of bounds"),
        "{said}"
    );
    Ok(())
}
