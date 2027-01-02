//! Unit and HTTP integration tests for CLI commands.

use super::*;
use crate::dsym::fixtures::{MachO, APP_UUID};
use crate::prompt::ScriptedPrompter;
use crate::resources::{
    cli_field_flags, field_flag_help, find_resource, parse_cli_field_value, CliFieldFlagDescriptor,
    FieldFlagKind, ParsedFieldFlags, PersonField,
};
use crate::telemetry::MAX_DSYM_FILES_PER_UPLOAD;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use std::future::IntoFuture;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::tempdir;
use tokio::net::TcpListener;

/// The columns of a resource that name people for a specific write operation (`Create` or `Update`).
fn person_fields_for(resource: &ResourceDescriptor, op: FieldFlagOperation) -> Vec<PersonField> {
    cli_field_flags(resource)
        .into_iter()
        .filter(|f| match op {
            FieldFlagOperation::Create => f.in_create,
            FieldFlagOperation::Update => f.in_update,
        })
        .filter_map(|f| f.person)
        .collect()
}

/// Convenience wrapper for parsing create field flags.
fn parse_dynamic_field_flags(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
) -> Result<ParsedFieldFlags, CliError> {
    parse_dynamic_field_flags_for(resource, FieldFlagOperation::Create, parsed)
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

/// Answers no OneUptime server gives on purpose, and what the CLI makes of them: a version
/// it fails to answer (500), a change event batch it ingests nothing of (OneUptime refuses
/// such a batch with a 400 instead), and an upload rate limited once. The same commands
/// against a real server are in `tests/real_server/`.
#[tokio::test]
async fn failure_paths_retries_idempotency_and_hints() -> Result<(), Box<dyn std::error::Error>> {
    let dsym_attempts = Arc::new(AtomicUsize::new(0));
    let dsym_attempts_cl = Arc::clone(&dsym_attempts);

    // Only the routes these commands ask; any other is answered 404.
    let app = Router::new()
        .route(
            "/api/version",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "down" })),
                )
            }),
        )
        .route(
            "/api/project/get-list",
            post(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "Invalid API key" })),
                )
            }),
        )
        .route(
            "/api/admin/health/doctor",
            get(|| async {
                Json(json!({
                    "findings": [{
                        "id": "disk-low",
                        "level": "fix",
                        "title": "Disk",
                        "sentence": "The data disk is almost full."
                    }],
                    "unchecked": []
                }))
            }),
        )
        .route(
            "/telemetry/change-events/v1/ingest",
            post(|| async { Json(json!({ "ingested": 0 })) }),
        )
        .route(
            "/dsyms/v1/upload",
            post(move || {
                let c = Arc::clone(&dsym_attempts_cl);
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({ "error": "rate limited" })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({ "dsyms": [{ "binaryName": "App" }] })),
                        )
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(axum::serve(listener, app).into_future());

    let base = format!("http://{addr}");
    let dir = tempdir()?;
    let (live_stderr, live_lines) = LiveStderr::kept();
    let rt = CliRuntime {
        env: EnvSource::from_pairs([
            ("HOME", dir.path().to_str().ok_or("utf8")?),
            ("ONEUPTIME_URL", &base),
            ("ONEUPTIME_API_KEY", "test-key-123456"),
            ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ing-key"),
        ]),
        config: ConfigManager::from_home(dir.path()),
        stdout_is_tty: false,
        stderr_is_tty: false,
        stdout_columns: None,
        stderr_columns: None,
        stdin_is_tty: false,
        stdin_data: None,
        prompter: SharedPrompter::default(),
        cli_version: "18.7.0".into(),
        retry_wait_unit: Duration::ZERO,
        live_stderr,
        live_stdout: LiveStdout::default(),
        follow_stop: None,
        follow_max_polls: None,
        ops_runner: None,
    };

    // A server that answers its version with an error is reachable and did not say it, as
    // Node's `getServerVersion` reads it. The refused key fails with 2, and the server's
    // finding to fix fails too.
    let doc = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
    assert_eq!(doc.exit_code, CliExitCode::AuthError, "{doc:?}");
    assert!(
        doc.stdout.contains(&format!(
            "[PASS] reachability: Reachable at {base} (CLI 18.7.0)\n"
        )),
        "{doc:?}"
    );
    assert!(
        doc.stdout
            .contains("[FAIL] authentication: API error (401): Invalid API key\n"),
        "{doc:?}"
    );
    assert!(doc.stdout.contains("[FAIL] server-health"), "{doc:?}");

    // Deploy ingested=0 error
    assert_eq!(
        run_cli(&args(&["oneuptime", "deploy"]), &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );

    // dSYM 429 retry succeeds on attempt 2
    let bin = dir.path().join("Retry.bin");
    fs::write(&bin, MachO::app().build())?;
    let dsym = run_cli(
        &args(&["oneuptime", "dsym", "upload", bin.to_str().ok_or("utf8")?]),
        &rt,
    )
    .await;
    assert_eq!(dsym.exit_code, CliExitCode::Success);
    assert_eq!(
        kept_lines(&live_lines),
        ["OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of 5."]
    );
    assert_eq!(dsym_attempts.load(Ordering::SeqCst), 2);

    server.abort();
    Ok(())
}

// ---------------------------------------------------------------------------------
// Recording fake OneUptime server for focused tests: canned replies per
// `METHOD /path` and a log of every request it received.
// ---------------------------------------------------------------------------------

/// Base URL nothing listens on, for commands that must fail before any request.
const UNREACHABLE_URL: &str = "http://127.0.0.1:9";

/// One canned reply of the fake server.
#[derive(Debug, Clone)]
struct Reply {
    status: StatusCode,
    body: String,
    header: Option<(&'static str, &'static str)>,
}

impl Reply {
    fn ok(body: Value) -> Self {
        Self::status(StatusCode::OK, body)
    }

    /// An answer of `body` as it is written, its keys in an order `json!` would sort.
    fn text(body: &str) -> Self {
        Self {
            status: StatusCode::OK,
            body: body.to_string(),
            header: None,
        }
    }

    fn status(status: StatusCode, body: Value) -> Self {
        Self {
            status,
            body: body.to_string(),
            header: None,
        }
    }

    fn with_header(self, name: &'static str, value: &'static str) -> Self {
        Self {
            header: Some((name, value)),
            ..self
        }
    }
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let mut response = (self.status, self.body).into_response();
        if let Some((name, value)) = self.header {
            response
                .headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
        response
    }
}

/// A request the fake received.
#[derive(Debug)]
struct Seen {
    method: Method,
    path: String,
    text: String,
    body: Value,
    token: Option<String>,
    at: std::time::Instant,
}

/// Routes are matched on method and path; the nth call to a route gets its nth reply,
/// and every later call its last one. Unrouted requests get a 404.
#[derive(Debug)]
struct Fake {
    routes: Vec<(Method, String, Vec<Reply>)>,
    seen: tokio::sync::Mutex<Vec<Seen>>,
}

impl Fake {
    /// JSON bodies of the requests received on `method path`, in arrival order.
    async fn bodies(&self, method: Method, path: &str) -> Vec<Value> {
        self.seen
            .lock()
            .await
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .map(|s| s.body.clone())
            .collect()
    }

    /// The bodies of those requests as they were written.
    async fn texts(&self, method: Method, path: &str) -> Vec<String> {
        self.seen
            .lock()
            .await
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .map(|s| s.text.clone())
            .collect()
    }

    /// When the requests on `method path` arrived, in arrival order.
    async fn arrivals(&self, method: Method, path: &str) -> Vec<std::time::Instant> {
        self.seen
            .lock()
            .await
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .map(|s| s.at)
            .collect()
    }

    /// `x-oneuptime-token` header of every request received, in arrival order.
    async fn tokens(&self) -> Vec<Option<String>> {
        self.seen
            .lock()
            .await
            .iter()
            .map(|s| s.token.clone())
            .collect()
    }
}

async fn fake_handler(
    State(fake): State<Arc<Fake>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Reply {
    let path = uri.path().to_string();
    let mut seen = fake.seen.lock().await;
    let nth = seen
        .iter()
        .filter(|s| s.method == method && s.path == path)
        .count();
    seen.push(Seen {
        method: method.clone(),
        path: path.clone(),
        text: String::from_utf8_lossy(&body).into_owned(),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        token: headers
            .get("x-oneuptime-token")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        at: std::time::Instant::now(),
    });
    fake.routes
        .iter()
        .find(|(m, p, _)| *m == method && *p == path)
        .and_then(|(_, _, replies)| replies.get(nth).or(replies.last()))
        .cloned()
        .unwrap_or_else(|| {
            Reply::status(
                StatusCode::NOT_FOUND,
                json!({ "error": format!("No fake route for {method} {path}.") }),
            )
        })
}

/// Starts the fake on an ephemeral local port; returns its base URL and request log.
async fn spawn_fake(
    routes: Vec<(Method, &str, Vec<Reply>)>,
) -> Result<(String, Arc<Fake>), Box<dyn std::error::Error>> {
    let fake = Arc::new(Fake {
        routes: routes
            .into_iter()
            .map(|(method, path, replies)| (method, path.to_string(), replies))
            .collect(),
        seen: tokio::sync::Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .fallback(fake_handler)
        .with_state(Arc::clone(&fake));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((base_url, fake))
}

/// A non-interactive runtime whose environment points the CLI at `base_url` with
/// API key `test-key-123456` and ingestion key `ingest-key-1`; retry waits take no time.
fn env_runtime(
    home: &std::path::Path,
    base_url: &str,
) -> Result<CliRuntime, Box<dyn std::error::Error>> {
    Ok(CliRuntime {
        env: EnvSource::from_pairs([
            ("HOME", home.to_str().ok_or("temp dir path is not UTF-8")?),
            ("ONEUPTIME_URL", base_url),
            ("ONEUPTIME_API_KEY", "test-key-123456"),
            ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ingest-key-1"),
        ]),
        config: ConfigManager::from_home(home),
        stdout_is_tty: false,
        stderr_is_tty: false,
        stdout_columns: None,
        stderr_columns: None,
        stdin_is_tty: false,
        stdin_data: None,
        prompter: SharedPrompter::default(),
        cli_version: "18.7.0".to_string(),
        retry_wait_unit: Duration::ZERO,
        live_stderr: LiveStderr::default(),
        live_stdout: LiveStdout::default(),
        follow_stop: None,
        follow_max_polls: None,
        ops_runner: None,
    })
}

/// Runs `oneuptime <tokens>` and asserts it failed with `exit_code`, printing nothing
/// on stdout and exactly `stderr`.
async fn assert_fails(rt: &CliRuntime, tokens: &[&str], exit_code: CliExitCode, stderr: &str) {
    let mut argv = vec!["oneuptime"];
    argv.extend_from_slice(tokens);
    let out = run_cli(&args(&argv), rt).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (exit_code, "", stderr),
        "oneuptime {}",
        tokens.join(" ")
    );
}

#[test]
fn from_process_reads_config_under_home_and_reports_the_package_version(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let home = dir.path().to_str().ok_or("temp dir path is not UTF-8")?;
    let rt = CliRuntime::from_process(EnvSource::from_pairs([("HOME", home)]), true);
    assert_eq!(
        rt.config.path()?,
        dir.path().join(".oneuptime").join("config.json")
    );
    assert!(rt.stdout_is_tty);
    assert_eq!(rt.stdin_data, None);
    assert_eq!(rt.cli_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(rt.retry_wait_unit, Duration::from_secs(1));
    Ok(())
}

#[tokio::test]
async fn malformed_resource_arguments_fail_before_any_request(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    // What Node printed for each (`fixtures/node_commander_errors.json` holds the rest).
    let cases: &[(&[&str], &str)] = &[
        (
            &[
                "user-override",
                "create",
                "--data",
                "{\"overrideUserId\":\"u0\"}",
                "--override-user-email",
                "ada@example.com",
            ],
            "Error: Give --override-user-id or --override-user-email, not both: each names the same person.",
        ),
        (
            &["incident", "update", "i1"],
            "Error: Give the fields to change: with their flags (`oneuptime incident update --help` lists them), or as JSON with --data or --file.",
        ),
    ];
    for (tokens, stderr) in cases {
        assert_fails(&rt, tokens, CliExitCode::GeneralError, stderr).await;
    }
    Ok(())
}

/// `fixtures/node_commander_errors.json`: command lines the Node CLI refuses before it
/// sends anything, each with the exit code and standard error it gave: commander's
/// refusals, and its commands' own of what they were given. Made by running the Node
/// CLI's `buildProgram()` over each, with `exitOverride`, `NO_COLOR=1`, and an API key and
/// instance URL in the environment.
const NODE_COMMANDER_ERRORS_JSON: &str = include_str!("../../fixtures/node_commander_errors.json");

#[tokio::test]
async fn command_lines_are_refused_in_the_words_node_refuses_them_with(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let refusals: Vec<Value> = serde_json::from_str(NODE_COMMANDER_ERRORS_JSON)?;
    assert_eq!(refusals.len(), 83);
    for refusal in &refusals {
        let words: Vec<String> = serde_json::from_value(refusal["args"].clone())?;
        let mut argv = vec!["oneuptime".to_string()];
        argv.extend(words.iter().cloned());
        let out = run_cli(&argv, &rt).await;
        assert_eq!(
            (
                Some(out.exit_code as u64),
                out.stdout.as_str(),
                Some(out.stderr.as_str())
            ),
            (refusal["exitCode"].as_u64(), "", refusal["stderr"].as_str()),
            "oneuptime {}",
            words.join(" ")
        );
    }
    Ok(())
}

/// Help asked for is printed on standard output, exit 0, before anything is refused; a
/// command left without the subcommand it needs prints its help on standard error, exit 1.
#[tokio::test]
async fn help_is_shown_where_commander_shows_it() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let usage = "Usage: oneuptime incident [options] [command]\n\nManage Incidents (database)";
    for (argv, shows, exit_code) in [
        (vec!["--help"], "Usage: oneuptime", CliExitCode::Success),
        (vec!["help"], "Usage: oneuptime", CliExitCode::Success),
        (
            vec!["help", "context"],
            "Usage: oneuptime context",
            CliExitCode::Success,
        ),
        (vec!["help", "incident"], usage, CliExitCode::Success),
        (vec!["incident", "--help"], usage, CliExitCode::Success),
        (
            vec!["incident", "--bogus", "--help"],
            usage,
            CliExitCode::Success,
        ),
        (vec!["incident", "help"], usage, CliExitCode::Success),
        (
            vec!["incident", "list", "--bogus", "-h"],
            "Usage: oneuptime incident list [options]\n\nList Incidents",
            CliExitCode::Success,
        ),
        // `help` shows the full help of what it names, as Node meant it to (its
        // `help incident` left out the subcommands, its `incident help create` the field
        // flags); the root's `help` reads only its first word.
        (vec!["help", "incident", "create"], usage, CliExitCode::Success),
        (
            vec!["incident", "help", "create"],
            "Usage: oneuptime incident create [options]\n\nCreate a new Incident\n\nOptions:\n  --data <json>",
            CliExitCode::Success,
        ),
        (
            vec!["context", "--help"],
            "Usage: oneuptime context",
            CliExitCode::Success,
        ),
        (
            vec!["context", "use", "--help"],
            "Usage: oneuptime context use",
            CliExitCode::Success,
        ),
        (
            vec!["whoami", "--bogus", "--help"],
            "Usage: oneuptime whoami",
            CliExitCode::Success,
        ),
        (vec![], "Usage: oneuptime", CliExitCode::GeneralError),
        (
            vec!["help", "xyzzy"],
            "Usage: oneuptime",
            CliExitCode::GeneralError,
        ),
        (
            vec!["context"],
            "Usage: oneuptime context",
            CliExitCode::GeneralError,
        ),
        (vec!["incident"], usage, CliExitCode::GeneralError),
    ] {
        let mut words = vec!["oneuptime"];
        words.extend(argv.iter().copied());
        let out = run_cli(&args(&words), &rt).await;
        let shown = if exit_code == CliExitCode::Success {
            (&out.stdout, &out.stderr)
        } else {
            (&out.stderr, &out.stdout)
        };
        assert_eq!(out.exit_code, exit_code, "{argv:?}");
        assert!(shown.0.contains(shows), "{argv:?}: {shown:?}");
        assert_eq!(shown.1, "", "{argv:?}");
    }
    let create_help = run_cli(&args(&["oneuptime", "incident", "help", "create"]), &rt).await;
    assert!(create_help.stdout.contains("\n  --title <text>"));
    let resource_help = run_cli(&args(&["oneuptime", "help", "incident"]), &rt).await;
    assert!(resource_help
        .stdout
        .contains("\n  acknowledge [options] <id>"));
    Ok(())
}

/// The CLI's own commands are read by clap from what commander read: each option once,
/// its value joined to its flag, then `--` and only the operands the command takes.
#[tokio::test]
async fn clap_reads_the_cli_own_commands_as_commander_read_them(
) -> Result<(), Box<dyn std::error::Error>> {
    let read = |argv: &[&str], path: &[&str], spec: &CommandSpec| -> Vec<String> {
        let words: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
        let (operands, unknown) = split_operands(&words);
        match read_command(&operands, &unknown, spec, &[]) {
            Reading::Runs(parsed) => clap_words(path, spec, &parsed),
            other => vec![format!("{other:?}")],
        }
    };
    let deploy = CommandSpec::new(&[], &["--attribute <key=value...>", "--since <duration>"]);
    assert_eq!(
        read(
            &[
                "--attribute",
                "a=1",
                "b=2",
                "--since",
                "-1h",
                "--attribute",
                "c=3"
            ],
            &["deploy"],
            &deploy
        ),
        [
            "deploy",
            "--attribute=a=1",
            "--attribute=b=2",
            "--attribute=c=3",
            "--since=-1h",
            "--"
        ]
    );
    let login = CommandSpec::new(&["[api-key]", "[instance-url]"], &["--skip-verify"]);
    assert_eq!(
        read(&["k", "u", "extra", "--skip-verify"], &["login"], &login),
        ["login", "--skip-verify", "--", "k", "u"]
    );
    let upload = CommandSpec::new(&["<paths...>"], &[]);
    assert_eq!(
        read(&["a", "b", "c"], &["dsym", "upload"], &upload),
        ["dsym", "upload", "--", "a", "b", "c"]
    );
    let short_only = CommandSpec::new(&[], &["-x"]);
    assert_eq!(read(&["-x"], &["x"], &short_only), ["x", "--"]);
    assert_eq!(
        read(&["--bogus"], &["x"], &short_only),
        ["Refused(\"error: unknown option '--bogus'\")"]
    );

    // `version` takes no argument, and lets one by.
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let out = run_cli(&args(&["oneuptime", "version", "extra"]), &rt).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (CliExitCode::Success, "18.7.0")
    );
    // `info`, which only this CLI has, is clap's alone.
    let out = run_cli(&args(&["oneuptime", "info", "extra"]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    assert!(
        out.stderr
            .starts_with("Error: error: unexpected argument 'extra' found"),
        "{:?}",
        out.stderr
    );
    Ok(())
}

#[tokio::test]
async fn invalid_json_arguments_fail_with_a_quoting_hint() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    // `parseJsonArg`: the value itself, then how to quote JSON in a shell.
    let quoting =
        "In Bash and zsh, wrap JSON in single quotes. Or put it in a file and use --file.";
    let cases: &[(&[&str], &str)] = &[
        (&["incident", "list", "--query", "{"], "{"),
        (&["incident", "list", "--sort", "asc"], "asc"),
        (&["incident", "count", "--query", "{"], "{"),
        (
            &[
                "incident",
                "count-by-group",
                "--group-by",
                "currentIncidentStateId",
                "--query",
                "{",
            ],
            "{",
        ),
        (
            &["incident", "create", "--data", "{\"title\":"],
            "{\"title\":",
        ),
    ];
    for (tokens, value) in cases {
        assert_fails(
            &rt,
            tokens,
            CliExitCode::GeneralError,
            &format!("Error: Invalid JSON: {value}\n{quoting}"),
        )
        .await;
    }

    // A --file that is not JSON is the file's fault, not the shell's: no quoting hint, as
    // Node passes JSON.parse's own words on. Relative paths resolve against the package
    // root, where tests run.
    let out = run_cli(
        &args(&["oneuptime", "incident", "create", "--file", "Cargo.toml"]),
        &rt,
    )
    .await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (
            CliExitCode::GeneralError,
            "Error: Unexpected token 'p', \"[package]\nn\"... is not valid JSON"
        )
    );
    Ok(())
}

/// `isColorDisabled` reads --no-color anywhere on the command line, so a command line that
/// cannot be read is printed without colour when it asks for none.
#[tokio::test]
async fn a_command_line_that_cannot_be_read_is_refused_in_commanders_plain_words(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let mut rt = CliRuntime {
        stdout_is_tty: true,
        ..env_runtime(dir.path(), UNREACHABLE_URL)?
    };
    rt.env.set("TERM", "xterm-256color");
    // Commander prints its refusal itself: never in colour, nor as JSON.
    for argv in [
        vec!["oneuptime", "--definitely-unknown"],
        vec!["oneuptime", "--definitely-unknown", "--no-color"],
        vec!["oneuptime", "--definitely-unknown", "--json"],
    ] {
        let out = run_cli(&args(&argv), &rt).await;
        assert_eq!(
            (out.exit_code, out.stderr.as_str()),
            (
                CliExitCode::GeneralError,
                "error: unknown option '--definitely-unknown'"
            ),
            "{argv:?}"
        );
    }
    Ok(())
}

/// An error is painted as chalk paints it: only when supports-color finds a level above 0
/// for standard output, from `TERM`, `FORCE_COLOR` and the terminal, and nothing turns
/// colour off: `NO_COLOR`, or `--no-color`.
#[tokio::test]
async fn errors_are_painted_only_when_supports_color_would_paint_them(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let painted = "\x1b[31mError: Context \"nope\" does not exist.\x1b[39m\n\x1b[33m`oneuptime context list` shows the saved contexts.\x1b[39m";
    let plain = "Error: Context \"nope\" does not exist.\n`oneuptime context list` shows the saved contexts.";
    type Case<'a> = (&'a [(&'a str, &'a str)], bool, &'a [&'a str], &'a str);
    let cases: &[Case] = &[
        // A terminal, but no TERM that says it paints: supports-color gives level 0.
        (&[], true, &[], plain),
        (&[("TERM", "xterm-256color")], true, &[], painted),
        (&[("TERM", "dumb")], true, &[], plain),
        // Not a terminal: painted only when forced.
        (&[("TERM", "xterm-256color")], false, &[], plain),
        (&[("FORCE_COLOR", "1")], false, &[], painted),
        (&[("FORCE_COLOR", "0"), ("TERM", "xterm")], true, &[], plain),
        // NO_COLOR, even empty, and --no-color win over everything else.
        (&[("TERM", "xterm"), ("NO_COLOR", "")], true, &[], plain),
        (&[("FORCE_COLOR", "3")], false, &["--no-color"], plain),
    ];
    for (pairs, is_tty, extra, expected) in cases {
        let mut rt = CliRuntime {
            stdout_is_tty: *is_tty,
            ..env_runtime(dir.path(), UNREACHABLE_URL)?
        };
        for (name, value) in pairs.iter() {
            rt.env.set(*name, *value);
        }
        let mut argv = vec!["oneuptime", "context", "use", "nope"];
        argv.extend_from_slice(extra);
        let out = run_cli(&args(&argv), &rt).await;
        assert_eq!(
            (out.exit_code, out.stderr.as_str()),
            (CliExitCode::GeneralError, *expected),
            "{pairs:?} tty={is_tty} {extra:?}"
        );
    }
    Ok(())
}

/// A key that may not read its project still signs in, and says no more. The refusal is
/// a stand-in's: OneUptime lets each of a project's API keys read the project (one with no
/// permission at all does), so only an older or a stricter server refuses it. The rest of
/// the login flow runs against a real server in `tests/real_server/session.rs`.
#[tokio::test]
async fn login_with_a_key_that_may_not_read_its_project_says_no_more(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/api/project/get-list",
        vec![Reply::status(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "message": "You do not have permission to read Project." }),
        )],
    )])
    .await?;
    let dir = tempdir()?;
    let mut rt = env_runtime(dir.path(), "")?;
    rt.env = EnvSource::from_pairs([(
        "HOME",
        dir.path().to_str().ok_or("temp dir path is not UTF-8")?,
    )]);
    let out = run_cli(&args(&["oneuptime", "login", "key-3", &base_url]), &rt).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::Success,
            "Logged in successfully. Context \"default\" is now active.",
            ""
        )
    );
    assert_eq!(
        fake.bodies(Method::POST, "/api/project/get-list").await,
        [json!({
            "query": {},
            "select": { "_id": true, "name": true },
            "skip": 0,
            "limit": 1,
            "sort": {},
        })]
    );
    Ok(())
}

/// The server sorts by the field a request names first, so the fields go as they were typed.
#[tokio::test]
async fn a_sort_is_sent_in_the_order_it_was_typed() -> Result<(), Box<dyn std::error::Error>> {
    const LIST: &str = "/api/incident/get-list";
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        LIST,
        vec![Reply::ok(json!({ "data": [], "count": 0 }))],
    )])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let sort = r#"{"title":"ASC","createdAt":"DESC"}"#;
    for more in [&[][..], &["--all"][..]] {
        let mut typed = vec!["oneuptime", "incident", "list", "--sort", sort];
        typed.extend(more);
        let out = run_cli(&args(&typed), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    }
    let sent = fake.texts(Method::POST, LIST).await;
    assert_eq!(sent.len(), 2);
    for text in sent {
        assert!(text.contains(&format!(r#""sort":{sort}"#)), "{text}");
    }
    Ok(())
}

/// `readKeyProject`'s `String(first.name || "")` and `_id` as text or the value it wraps.
#[test]
fn key_project_reads_ids_and_names_as_javascript_writes_them() {
    let cases = [
        (json!({ "_id": "a", "name": "Acme" }), ("a", "Acme")),
        (json!({ "_id": { "value": "b" }, "name": 0 }), ("b", "")),
        (json!({ "name": false }), ("", "")),
        (
            json!({ "_id": { "value": 7 }, "name": 12.5 }),
            ("7", "12.5"),
        ),
        (json!({ "_id": null, "name": true }), ("", "true")),
        (
            json!({ "_id": "c", "name": [null, 0, false, "x", { "a": 1 }, [1, 2]] }),
            ("c", ",0,false,x,[object Object],1,2"),
        ),
        (json!({ "_id": "d", "name": {} }), ("d", "[object Object]")),
    ];
    for (row, (id, name)) in cases {
        assert_eq!(
            key_project(&row),
            (id.to_string(), name.to_string()),
            "{row}"
        );
    }
}

/// `String(value)` and a read error's message as Node writes them: the cost `110.0` is
/// `110`, as the breakdown's total line prints it.
#[test]
fn values_and_read_errors_are_written_as_node_writes_them() {
    assert_eq!(js_string(&json!(110.0)), "110");
    assert_eq!(js_string(&json!(120.5)), "120.5");
    assert_eq!(js_string(&json!([1.0, null, "a"])), "1,,a");
    assert_eq!(js_to_string(&Value::Null), "null");
    assert_eq!(js_to_string(&json!(1e21)), "1e+21");
    assert_eq!(node_read_error("x", &std::io::Error::other("boom")), "boom");
}

#[tokio::test]
async fn login_takes_the_key_from_the_environment_without_a_shell_history_warning(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let mut rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    rt.stdout_is_tty = true;
    let out = run_cli(
        &args(&[
            "oneuptime",
            "login",
            "--skip-verify",
            "--context-name",
            "ci",
        ]),
        &rt,
    )
    .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "Logged in successfully. Context \"ci\" is now active."
    );
    assert_eq!(out.stderr, "");

    let cfg = rt.config.load()?;
    assert_eq!(cfg.current_context, "ci");
    let saved = cfg.contexts.get("ci").ok_or("context ci was not saved")?;
    assert_eq!(saved.api_key, "test-key-123456");
    assert_eq!(saved.api_url, "http://127.0.0.1:9");
    Ok(())
}

/// Runtime with saved contexts `prod` and `staging`, `staging` being current.
fn two_context_runtime(home: &std::path::Path) -> Result<CliRuntime, Box<dyn std::error::Error>> {
    let rt = env_runtime(home, UNREACHABLE_URL)?;
    for name in ["prod", "staging"] {
        rt.config.add_context(CliContext {
            name: name.to_string(),
            api_url: format!("https://{name}.example"),
            api_key: format!("{name}-key-123456"),
            other: Default::default(),
        })?;
    }
    rt.config.set_current_context("staging")?;
    Ok(rt)
}

#[tokio::test]
async fn context_list_table_marks_only_the_current_context(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = two_context_runtime(dir.path())?;
    let out = run_cli(&args(&["oneuptime", "context", "list", "-o", "table"]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::Success);
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "┌───┬─────────┬─────────────────────────┐",
            "│   │ Name    │ URL                     │",
            "├───┼─────────┼─────────────────────────┤",
            "│   │ prod    │ https://prod.example    │",
            "├───┼─────────┼─────────────────────────┤",
            "│ * │ staging │ https://staging.example │",
            "└───┴─────────┴─────────────────────────┘",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn context_current_quiet_prints_just_the_name() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = two_context_runtime(dir.path())?;
    let out = run_cli(&args(&["oneuptime", "context", "current", "-q"]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::Success);
    assert_eq!(out.stdout, "staging");
    Ok(())
}

/// REGRESSION (#18515): a configuration that could not be read was taken for an empty one, and
/// the next `login` wrote over it.
#[tokio::test]
async fn a_configuration_that_cannot_be_read_is_named_and_kept(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let mut rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    rt.env = EnvSource::from_pairs([
        ("HOME", dir.path().to_str().ok_or("utf8")?),
        ("NO_COLOR", "1"),
    ]);
    (rt.stdin_is_tty, rt.stdout_is_tty) = (true, true);
    let prompter = ScriptedPrompter::new(&[]);
    rt.prompter = SharedPrompter(prompter.clone());
    let file = rt.config.path()?.to_path_buf();
    fs::create_dir_all(file.parent().ok_or("no parent")?)?;
    let broken = r#"{"contexts": {prod"#;
    fs::write(&file, broken)?;
    let problem = format!(
        "{} cannot be read: at line 1, column 15 it is not what the CLI writes there. It is left as it is: correct it, or move it away and run `oneuptime login` again.",
        file.display()
    );
    let error = format!("Error: {problem}");
    let no_key = format!("Authentication error: No credentials found. {problem}");
    for (tokens, code, said) in [
        (&["login"][..], CliExitCode::GeneralError, &error),
        (&["context", "list"], CliExitCode::GeneralError, &error),
        (&["context", "current"], CliExitCode::GeneralError, &error),
        (&["whoami"], CliExitCode::AuthError, &no_key),
        (&["incident", "count"], CliExitCode::AuthError, &no_key),
    ] {
        assert_fails(&rt, tokens, code, said).await;
    }
    assert_eq!(prompter.asked(), Vec::<String>::new());
    assert_eq!(fs::read_to_string(&file)?, broken);

    // A context that cannot be read is named beside those that can.
    fs::write(
        &file,
        r#"{"contexts":{"prod":{"name":"prod"},"old":{"name":"old","apiKey":7}}}"#,
    )?;
    let out = run_cli(&args(&["oneuptime", "context", "list", "-q"]), &rt).await;
    let problem = format!(
        "Context \"old\" in {} cannot be read. Correct it there, or save it again with `oneuptime login --context-name old`.",
        file.display()
    );
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr),
        (CliExitCode::Success, "prod", problem)
    );
    Ok(())
}

/// Runs `oneuptime <tokens>`, which must succeed and say nothing on standard error, and
/// gives what it printed.
async fn printed(rt: &CliRuntime, tokens: &[&str]) -> String {
    let mut argv = vec!["oneuptime"];
    argv.extend_from_slice(tokens);
    let out = run_cli(&args(&argv), rt).await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (CliExitCode::Success, ""),
        "oneuptime {}",
        tokens.join(" ")
    );
    out.stdout
}

/// Numbers as Node's CLI printed them, as JavaScript writes the double `JSON.parse` read:
/// in JSON, YAML, a table and a count. `-q` prints a record's ID only when it is text, and
/// an answer that is itself a number as that number, as `extractQuietId` did (#14781).
#[tokio::test]
async fn numbers_are_printed_as_javascript_writes_them() -> Result<(), Box<dyn std::error::Error>> {
    // Stand-in: OneUptime's Rust server sends no `1e21`, and no record ID as a number.
    let (base_url, _fake) = spawn_fake(vec![
        (
            Method::POST,
            "/api/incident/get-list",
            vec![Reply::text(
                r#"{"data":[{"_id":"i1","cost":80.0,"big":1e21,"small":1.5e-7,"total":1.5E3},{"_id":7.0,"id":"i2","cost":2.50}],"count":2,"limit":10,"skip":0}"#,
            )],
        ),
        (
            Method::POST,
            "/api/incident/count",
            vec![
                Reply::text(r#"{"count":80.0}"#),
                Reply::text(r#"{"count":80.0}"#),
                Reply::text(r#"{"count":1e21}"#),
            ],
        ),
    ])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    assert_eq!(
        printed(&rt, &["incident", "list", "-o", "json"]).await,
        [
            "[",
            "  {",
            "    \"_id\": \"i1\",",
            "    \"cost\": 80,",
            "    \"big\": 1e+21,",
            "    \"small\": 1.5e-7,",
            "    \"total\": 1500",
            "  },",
            "  {",
            "    \"_id\": 7,",
            "    \"id\": \"i2\",",
            "    \"cost\": 2.5",
            "  }",
            "]",
        ]
        .join("\n")
    );
    assert_eq!(
        printed(&rt, &["incident", "list", "-o", "yaml"]).await,
        [
            "- _id: i1",
            "  cost: 80",
            "  big: 1e+21",
            "  small: 1.5e-7",
            "  total: 1500",
            "- _id: 7",
            "  id: i2",
            "  cost: 2.5",
        ]
        .join("\n")
    );
    // Each row's cells under the header, the first record's columns in its order.
    let table = printed(&rt, &["incident", "list", "-o", "table"]).await;
    let rows: Vec<Vec<&str>> = table
        .lines()
        .filter(|line| line.starts_with("│ "))
        .map(|line| {
            line.split('│')
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect()
        })
        .collect();
    assert_eq!(
        rows,
        [
            vec!["_id", "cost", "big", "small", "total"],
            vec!["i1", "80", "1e+21", "1.5e-7", "1500"],
            vec!["7", "2.5"],
        ],
        "{table}"
    );
    assert_eq!(printed(&rt, &["incident", "list", "-q"]).await, "i1\ni2");

    assert_eq!(
        printed(&rt, &["incident", "count", "-o", "json"]).await,
        "80"
    );
    assert_eq!(printed(&rt, &["incident", "count", "-q"]).await, "80");
    assert_eq!(
        printed(&rt, &["incident", "count", "-o", "table"]).await,
        "1e+21"
    );
    Ok(())
}

/// What `incident list` and `incident get` print of an answer, as JSON, YAML, a table and a
/// wide table: each object's keys, and a table's columns, in the order the server sent
/// them, as `JSON.parse` kept them for Node's CLI (#14645). The JSON and the YAML are what
/// Node's `formatOutput` printed for this answer.
#[tokio::test]
async fn a_list_and_a_record_are_printed_in_the_order_the_server_sent_their_keys(
) -> Result<(), Box<dyn std::error::Error>> {
    // Stand-in: OneUptime's Rust server sorts the keys it sends; only another sends them so.
    let (base_url, _fake) = spawn_fake(vec![
        (
            Method::POST,
            "/api/incident/get-list",
            vec![Reply::text(
                r#"{"data":[{"title":"Checkout down","_id":"i1","state":{"name":"Identified","_id":"s1"},"createdAt":{"value":"2026-10-14T09:12:44.000Z","_type":"DateTime"},"number":7,"labels":[{"title":"prod","_id":"l1"}],"zone":{"b":1,"a":2}},{"_id":"i2","title":"Search slow","number":8}],"count":2,"limit":10,"skip":0}"#,
            )],
        ),
        (
            Method::POST,
            "/api/incident/i1/get-item",
            vec![Reply::text(
                r#"{"title":"Checkout down","_id":"i1","state":{"name":"Identified","_id":"s1"},"zone":{"b":1,"a":2}}"#,
            )],
        ),
    ])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    assert_eq!(
        printed(&rt, &["incident", "list", "-o", "json"]).await,
        [
            "[",
            "  {",
            "    \"title\": \"Checkout down\",",
            "    \"_id\": \"i1\",",
            "    \"state\": {",
            "      \"name\": \"Identified\",",
            "      \"_id\": \"s1\"",
            "    },",
            "    \"createdAt\": {",
            "      \"value\": \"2026-10-14T09:12:44.000Z\",",
            "      \"_type\": \"DateTime\"",
            "    },",
            "    \"number\": 7,",
            "    \"labels\": [",
            "      {",
            "        \"title\": \"prod\",",
            "        \"_id\": \"l1\"",
            "      }",
            "    ],",
            "    \"zone\": {",
            "      \"b\": 1,",
            "      \"a\": 2",
            "    }",
            "  },",
            "  {",
            "    \"_id\": \"i2\",",
            "    \"title\": \"Search slow\",",
            "    \"number\": 8",
            "  }",
            "]",
        ]
        .join("\n")
    );
    assert_eq!(
        printed(&rt, &["incident", "list", "-o", "yaml"]).await,
        [
            "- title: Checkout down",
            "  _id: i1",
            "  state:",
            "    name: Identified",
            "    _id: s1",
            "  createdAt:",
            "    value: 2026-10-14T09:12:44.000Z",
            "    _type: DateTime",
            "  number: 7",
            "  labels:",
            "    - title: prod",
            "      _id: l1",
            "  zone:",
            "    b: 1",
            "    a: 2",
            "- _id: i2",
            "  title: Search slow",
            "  number: 8",
        ]
        .join("\n")
    );
    // Every column of the first record, in its order; a value a table shows as JSON keeps
    // the order of its keys too.
    assert_eq!(
        printed(&rt, &["incident", "list", "-o", "wide"]).await,
        [
            "┌───────────────┬─────┬────────────┬─────────────────────────┬────────┬────────┬───────────────┐",
            "│ title         │ _id │ state      │ createdAt               │ number │ labels │ zone          │",
            "├───────────────┼─────┼────────────┼─────────────────────────┼────────┼────────┼───────────────┤",
            "│ Checkout down │ i1  │ Identified │ 2026-10-14 09:12:44 UTC │ 7      │ prod   │ {\"b\":1,\"a\":2} │",
            "├───────────────┼─────┼────────────┼─────────────────────────┼────────┼────────┼───────────────┤",
            "│ Search slow   │ i2  │            │                         │ 8      │        │               │",
            "└───────────────┴─────┴────────────┴─────────────────────────┴────────┴────────┴───────────────┘",
        ]
        .join("\n")
    );
    // Six columns: `_id`, `title` and `createdAt` first, then the others in their order.
    assert_eq!(
        printed(&rt, &["incident", "list", "-o", "table"]).await,
        [
            "┌─────┬───────────────┬─────────────────────────┬────────────┬────────┬────────┐",
            "│ _id │ title         │ createdAt               │ state      │ number │ labels │",
            "├─────┼───────────────┼─────────────────────────┼────────────┼────────┼────────┤",
            "│ i1  │ Checkout down │ 2026-10-14 09:12:44 UTC │ Identified │ 7      │ prod   │",
            "├─────┼───────────────┼─────────────────────────┼────────────┼────────┼────────┤",
            "│ i2  │ Search slow   │                         │            │ 8      │        │",
            "└─────┴───────────────┴─────────────────────────┴────────────┴────────┴────────┘",
        ]
        .join("\n")
    );
    // A record as a table: its fields in their order.
    assert_eq!(
        printed(&rt, &["incident", "get", "i1", "-o", "table"]).await,
        [
            "┌───────┬───────────────┐",
            "│ title │ Checkout down │",
            "├───────┼───────────────┤",
            "│ _id   │ i1            │",
            "├───────┼───────────────┤",
            "│ state │ Identified    │",
            "├───────┼───────────────┤",
            "│ zone  │ {\"b\":1,\"a\":2} │",
            "└───────┴───────────────┘",
        ]
        .join("\n")
    );
    assert_eq!(
        printed(&rt, &["incident", "get", "i1", "-o", "json"]).await,
        [
            "{",
            "  \"title\": \"Checkout down\",",
            "  \"_id\": \"i1\",",
            "  \"state\": {",
            "    \"name\": \"Identified\",",
            "    \"_id\": \"s1\"",
            "  },",
            "  \"zone\": {",
            "    \"b\": 1,",
            "    \"a\": 2",
            "  }",
            "}",
        ]
        .join("\n")
    );
    Ok(())
}

/// What the CLI answers of itself, as `--json` and `-o yaml` print it: each object's keys
/// in the order Node's CLI wrote them (#14645), not sorted.
#[tokio::test]
async fn the_clis_own_answers_have_their_keys_in_the_order_node_wrote_them(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = two_context_runtime(dir.path())?;
    assert_eq!(
        printed(&rt, &["version", "--json"]).await,
        "{\n  \"version\": \"18.7.0\"\n}"
    );
    assert_eq!(
        printed(&rt, &["context", "list", "--json"]).await,
        [
            "[",
            "  {",
            "    \"name\": \"prod\",",
            "    \"apiUrl\": \"https://prod.example\",",
            "    \"isCurrent\": false",
            "  },",
            "  {",
            "    \"name\": \"staging\",",
            "    \"apiUrl\": \"https://staging.example\",",
            "    \"isCurrent\": true",
            "  }",
            "]",
        ]
        .join("\n")
    );
    assert_eq!(
        printed(&rt, &["context", "list", "-o", "yaml"]).await,
        [
            "- name: prod",
            "  apiUrl: https://prod.example",
            "  isCurrent: false",
            "- name: staging",
            "  apiUrl: https://staging.example",
            "  isCurrent: true",
        ]
        .join("\n")
    );
    assert_eq!(
        printed(&rt, &["context", "current", "--json"]).await,
        [
            "{",
            "  \"name\": \"staging\",",
            "  \"apiUrl\": \"https://staging.example\",",
            "  \"apiKey\": \"stag****3456\"",
            "}",
        ]
        .join("\n")
    );
    assert_eq!(
        printed(&rt, &["context", "current", "-o", "yaml"]).await,
        "name: staging\napiUrl: https://staging.example\napiKey: stag****3456"
    );
    assert_eq!(
        printed(&rt, &["context", "use", "prod", "--json"]).await,
        "{\n  \"name\": \"prod\",\n  \"isCurrent\": true\n}"
    );
    assert_eq!(
        printed(&rt, &["context", "delete", "staging", "--json"]).await,
        "{\n  \"name\": \"staging\",\n  \"deleted\": true\n}"
    );
    // The key and the URL of the environment, which no saved context has.
    assert_eq!(
        printed(&rt, &["whoami", "--json"]).await,
        [
            "{",
            "  \"authenticated\": true,",
            "  \"url\": \"http://127.0.0.1:9\",",
            "  \"apiKey\": \"test****3456\",",
            "  \"context\": null,",
            "  \"cliVersion\": \"18.7.0\"",
            "}",
        ]
        .join("\n")
    );
    assert_eq!(
        printed(&rt, &["whoami", "-o", "yaml"]).await,
        "authenticated: true\nurl: http://127.0.0.1:9\napiKey: test****3456\ncontext: null\ncliVersion: 18.7.0"
    );
    assert_eq!(
        printed(&rt, &["login", "--skip-verify", "--json"]).await,
        [
            "{",
            "  \"name\": \"default\",",
            "  \"apiUrl\": \"http://127.0.0.1:9\",",
            "  \"isCurrent\": true,",
            "  \"verified\": false",
            "}",
        ]
        .join("\n")
    );
    let script = printed(&rt, &["completion", "bash"]).await;
    assert_eq!(
        printed(&rt, &["completion", "bash", "--json"]).await,
        format!(
            "{{\n  \"shell\": \"bash\",\n  \"script\": {}\n}}",
            serde_json::to_string(&script)?
        )
    );
    assert_eq!(
        printed(
            &rt,
            &["resources", "--search", "incident-severity", "--json"]
        )
        .await,
        [
            "[",
            "  {",
            "    \"name\": \"incident-severity\",",
            "    \"singularName\": \"Incident Severity\",",
            "    \"pluralName\": \"Incident Severities\",",
            "    \"modelType\": \"database\",",
            "    \"apiPath\": \"/incident-severity\",",
            "    \"operations\": [",
            "      \"list\",",
            "      \"get\",",
            "      \"create\",",
            "      \"update\",",
            "      \"delete\",",
            "      \"count\",",
            "      \"count-by-group\"",
            "    ],",
            "    \"actions\": []",
            "  }",
            "]",
        ]
        .join("\n")
    );

    // Nobody signed in: nothing in the environment, and no context saved.
    let alone = tempdir()?;
    let mut rt = env_runtime(alone.path(), UNREACHABLE_URL)?;
    rt.env = EnvSource::from_pairs([("HOME", alone.path().to_str().ok_or("utf8")?)]);
    assert_eq!(
        printed(&rt, &["whoami", "--json"]).await,
        "{\n  \"authenticated\": false\n}"
    );
    Ok(())
}

#[tokio::test]
async fn whoami_without_check_describes_environment_credentials(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;

    let text = run_cli(&args(&["oneuptime", "whoami"]), &rt).await;
    assert_eq!(text.exit_code, CliExitCode::Success);
    // Credentials from the environment belong to no saved context, and only --check
    // names the versions.
    assert_eq!(
        text.stdout,
        "URL:     http://127.0.0.1:9\nAPI Key: test****3456"
    );

    let structured = run_cli(&args(&["oneuptime", "whoami", "--json"]), &rt).await;
    assert_eq!(structured.exit_code, CliExitCode::Success);
    assert_eq!(
        serde_json::from_str::<Value>(&structured.stdout)?,
        json!({
            "authenticated": true,
            "url": "http://127.0.0.1:9",
            "apiKey": "test****3456",
            "context": null,
            "cliVersion": "18.7.0",
        })
    );
    Ok(())
}

/// Stand-in: OneUptime answers its own release and lets each of a project's keys read the
/// project, so only an older or a stricter server leaves these unknown.
#[tokio::test]
async fn whoami_check_says_what_it_could_not_learn() -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, fake) = spawn_fake(vec![
        (
            Method::GET,
            "/api/version",
            vec![Reply::ok(json!({ "version": "dev-build" }))],
        ),
        (
            Method::POST,
            "/api/project/get-list",
            vec![Reply::status(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "error": "No permission to list projects" }),
            )],
        ),
    ])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let out = run_cli(&args(&["oneuptime", "whoami", "--check"]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    // A version that names no release is none, so there is nothing to compare.
    assert_eq!(
        out.stdout,
        format!(
            "OneUptime takes this API key.\n\
             URL:     {base_url}\n\
             API Key: test****3456\n\
             Project: this key may not read its project\n\
             Server:  did not say its version\n\
             CLI:     18.7.0"
        )
    );
    assert_eq!(out.stderr, "");
    assert_eq!(
        fake.bodies(Method::POST, "/api/project/get-list").await,
        [json!({
            "query": {},
            "select": { "_id": true, "name": true },
            "skip": 0,
            "limit": 1,
            "sort": {},
        })]
    );
    Ok(())
}

#[tokio::test]
async fn resources_table_filtered_to_analytics_lists_only_analytics_models(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let out = run_cli(
        &args(&[
            "oneuptime",
            "resources",
            "--type",
            "analytics",
            "-o",
            "table",
        ]),
        &rt,
    )
    .await;
    assert_eq!(out.exit_code, CliExitCode::Success);
    let lines: Vec<&str> = out.stdout.lines().collect();
    // The rows under the header, then a blank line and the total.
    let rows: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("│ "))
        .skip(1)
        .collect();
    assert!(
        rows.iter().any(|row| row.starts_with("│ span ")),
        "{rows:?}"
    );
    assert!(
        rows.iter().all(|row| row.contains(" │ analytics │ ")),
        "{rows:?}"
    );
    assert_eq!(
        lines.get(lines.len() - 3..),
        Some(
            [
                lines[lines.len() - 3],
                "",
                format!("Total: {} resources", rows.len()).as_str()
            ]
            .as_slice()
        )
    );
    assert!(lines[lines.len() - 3].starts_with('└'));
    Ok(())
}

/// Stand-in with the three endpoints `oneuptime doctor` probes, for the answers OneUptime
/// does not give: the doctor against a real server is in `tests/real_server/session.rs`.
async fn spawn_doctor_fake(
    version: Reply,
    project: Reply,
    admin: Option<Reply>,
) -> Result<(String, Arc<Fake>), Box<dyn std::error::Error>> {
    let mut routes = vec![
        (Method::GET, "/api/version", vec![version]),
        (Method::POST, "/api/project/get-list", vec![project]),
    ];
    routes.extend(admin.map(|reply| (Method::GET, "/api/admin/health/doctor", vec![reply])));
    spawn_fake(routes).await
}

/// Stand-in: OneUptime serves its admin health and lets each key read its project, so a
/// 404 and a refused project come only from an older server.
#[tokio::test]
async fn doctor_passes_with_a_scoped_key_on_a_server_without_admin_health(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, _fake) = spawn_doctor_fake(
        Reply::ok(json!({ "version": "nightly" })),
        Reply::status(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": "No permission" }),
        ),
        None,
    )
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let out = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        format!(
            "[PASS] credentials: Using {base_url} (key test****3456)\n\
             [PASS] reachability: Reachable at {base_url} (CLI 18.7.0)\n\
             [PASS] authentication: API key accepted by server (limited project read scope)\n\
             [SKIP] server-health: Skipped /api/admin/health/doctor (master admin access required)"
        )
    );
    Ok(())
}

/// Stand-in: OneUptime refuses a wrong key with a 400 and never fails its health with a
/// 500 on purpose; the 400 against a real server is in `tests/real_server/session.rs`.
#[tokio::test]
async fn doctor_fails_auth_when_the_key_is_rejected_and_warns_on_admin_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, _fake) = spawn_doctor_fake(
        Reply::ok(json!({ "version": "18.7.0" })),
        Reply::status(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Invalid API key" }),
        ),
        Some(Reply::status(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "database down" }),
        )),
    )
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let out = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::AuthError);
    assert_eq!(
        out.stdout,
        format!(
            "[PASS] credentials: Using {base_url} (key test****3456)\n\
             [PASS] reachability: Reachable at {base_url} (server 18.7.0, CLI 18.7.0)\n\
             [FAIL] authentication: API error (401): Invalid API key\n\
             [WARN] server-health: Admin doctor returned HTTP 500: database down"
        )
    );
    Ok(())
}

/// Stand-in: OneUptime's admin health always lists its findings; `{}` is another server's.
#[tokio::test]
async fn doctor_warns_on_an_admin_health_answer_without_findings(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, _fake) = spawn_doctor_fake(
        Reply::ok(json!({ "version": "18.7.0" })),
        Reply::ok(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })),
        Some(Reply::ok(json!({}))),
    )
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let out = run_cli(&args(&["oneuptime", "doctor", "--json"]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::Success);
    let report: Value = serde_json::from_str(&out.stdout)?;
    assert_eq!(report["ok"], json!(true));
    assert_eq!(report["cliVersion"], json!("18.7.0"));
    assert_eq!(
        report["checks"][3],
        json!({
            "name": "server-health",
            "status": "warn",
            "detail": "The server's answer to /api/admin/health/doctor lists no findings the CLI can read, so it cannot tell how OneUptime is. Open OneUptime Health in the Admin Dashboard.",
            "findings": [],
            "unchecked": [],
        })
    );
    Ok(())
}

/// Stand-in: OneUptime does not redirect its admin health; a proxy in front of it might.
#[tokio::test]
async fn doctor_skips_admin_health_that_redirects_to_another_server(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, fake) = spawn_doctor_fake(
        Reply::ok(json!({ "version": "18.7.0" })),
        Reply::ok(json!({ "data": [{ "_id": "p1", "name": "Acme" }] })),
        Some(
            Reply::status(StatusCode::FOUND, json!({}))
                .with_header("location", "http://elsewhere.invalid/health"),
        ),
    )
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let out = run_cli(&args(&["oneuptime", "doctor"]), &rt).await;
    // A refused redirect leaves the check unrun: skipped, not failed.
    assert_eq!(out.exit_code, CliExitCode::Success);
    let last = out.stdout.lines().last().ok_or("doctor printed nothing")?;
    assert!(
        last.starts_with(
            "[SKIP] server-health: Skipped /api/admin/health/doctor: Request failed to http://127.0.0.1:"
        ) && last.contains(
            "If the server is at http://elsewhere.invalid, set its address to that."
        ),
        "{last}"
    );
    assert_eq!(
        fake.bodies(Method::GET, "/api/admin/health/doctor")
            .await
            .len(),
        1
    );
    Ok(())
}

/// Answers every request with a success and `body`; returns its base URL.
async fn serve_everywhere(
    content_type: &'static str,
    body: &'static str,
) -> Result<String, Box<dyn std::error::Error>> {
    serve_everywhere_with(StatusCode::OK, content_type, body).await
}

/// A server that answers every request with `status` and `body`.
async fn serve_everywhere_with(
    status: StatusCode,
    content_type: &'static str,
    body: &'static str,
) -> Result<String, Box<dyn std::error::Error>> {
    let answer = move || async move { (status, [("content-type", content_type)], body) };
    let app = Router::new().fallback(answer);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(base_url)
}

/// No command takes an answer for OneUptime's that is not: neither a web page, which another
/// web site and a proxy that asks for a sign-in answer every request with, nor JSON without
/// what the command needs. It fails as for a server that cannot be reached, prints nothing as
/// if it were a record, and saves nothing.
#[tokio::test]
async fn an_answer_that_is_not_oneuptimes_fails_every_command(
) -> Result<(), Box<dyn std::error::Error>> {
    const RECORD: &str = "6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11";
    let dir = tempdir()?;
    let path_of = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    let (manifest, checks, export) = (
        path_of("manifest.json"),
        path_of("checks.yaml"),
        path_of("focus.csv"),
    );
    fs::write(&manifest, "{}")?;
    fs::write(&checks, "checks: []")?;
    let binary = dsym_binary(dir.path())?;

    // Each command, and what an answer of `{}` lacks: OneUptime itself answers an update and a
    // delete so, and a file is any text.
    let (id, list) = (Some("the record's ID"), Some("a list of records"));
    let commands: [(&[&str], Option<&str>); 21] = [
        (&["login", "test-key-123456"], list),
        (&["whoami", "--check"], list),
        (&["incident", "create", "--title", "Checkout down"], id),
        (&["incident", "get", RECORD], id),
        (&["incident", "update", RECORD, "--title", "Down"], None),
        (&["incident", "delete", RECORD, "--force"], None),
        (&["incident", "list"], list),
        (&["incident", "list", "--all"], list),
        (&["incident", "count"], Some("a count")),
        (
            &["monitor", "count-by-group", "--group-by", "monitorType"],
            Some("the groups"),
        ),
        (&["incident", "acknowledge", RECORD], list),
        (&["incident", "add-note", RECORD, "--note", "Seen"], id),
        (&["incident", "add-note", "#5", "--note", "Seen"], list),
        (&["logs"], list),
        (&["logs", "--follow"], list),
        (
            &["dbt", "upload", "--manifest", &manifest],
            Some("the dbt project"),
        ),
        (&["dsym", "upload", &binary], Some("the dSYMs it stored")),
        (&["data-checks", "apply", &checks], Some("what it applied")),
        (&["cloud-cost", "breakdown"], Some("the costs")),
        (&["cloud-cost", "breakdown", "--csv"], None),
        (&["cloud-cost", "export", "--file", &export], None),
    ];
    let page = serve_everywhere("text/html", "<!doctype html><title>Sign in</title>").await?;
    let empty = serve_everywhere("application/json", "{}").await?;
    for (tokens, lacks) in commands {
        for (base_url, answered) in [
            (&page, Some("with a web page".to_string())),
            (&empty, lacks.map(|lacks| format!("without {lacks}"))),
        ] {
            let Some(answered) = answered else { continue };
            let rt = env_runtime(dir.path(), base_url)?;
            assert_fails(
                &rt,
                tokens,
                CliExitCode::GeneralError,
                &format!(
                    "Error: {base_url} answered {answered}, not as OneUptime does.\n\
                     Check the address: it is the one you open OneUptime at, such as https://oneuptime.com. If a proxy in front of it asks for a sign-in, let the CLI's requests through without one."
                ),
            )
            .await;
        }
    }
    // The login saved no address and no key, and the export wrote no file.
    let runtime = env_runtime(dir.path(), &page)?;
    assert!(!runtime.config.path()?.exists());
    assert!(!std::path::Path::new(&export).exists());
    Ok(())
}

/// A failure that comes with a web page is told in one line, with what to do about it. The page
/// is not printed, and its words choose neither the hint nor the exit code. Stand-in: a proxy
/// sends these when OneUptime does not answer it.
#[tokio::test]
async fn a_failure_that_is_a_web_page_is_told_without_the_page(
) -> Result<(), Box<dyn std::error::Error>> {
    const PAGE: &str =
        "<html>\r\n<head><title>Error</title></head>\r\n<body>API key not found</body></html>\r\n";
    const CHECK: &str = "Check the address: it is the one you open OneUptime at, such as https://oneuptime.com. If a proxy in front of it asks for a sign-in, let the CLI's requests through without one.";
    const WAIT: &str = "The proxy in front of OneUptime got no answer from it: OneUptime may be starting or stopped. Try again in a minute.";
    let dir = tempdir()?;
    for (status, content_type, hint) in [
        (StatusCode::BAD_REQUEST, "text/html", CHECK),
        (StatusCode::UNAUTHORIZED, "text/html; charset=utf-8", CHECK),
        (StatusCode::NOT_FOUND, "text/plain", CHECK),
        (StatusCode::INTERNAL_SERVER_ERROR, "text/html", CHECK),
        (StatusCode::BAD_GATEWAY, "text/html", WAIT),
        (StatusCode::SERVICE_UNAVAILABLE, "Text/HTML", WAIT),
        (StatusCode::GATEWAY_TIMEOUT, "text/html", WAIT),
    ] {
        let base_url = serve_everywhere_with(status, content_type, PAGE).await?;
        let rt = env_runtime(dir.path(), &base_url)?;
        for tokens in [
            &["incident", "create", "--title", "Checkout down"][..],
            &["incident", "list"],
        ] {
            assert_fails(
                &rt,
                tokens,
                CliExitCode::GeneralError,
                &format!(
                    "API error ({}): {base_url} answered with a web page, not as OneUptime does.\n{hint}",
                    status.as_u16()
                ),
            )
            .await;
        }
    }

    // The doctor's health check too, which only warns.
    let page = Reply {
        status: StatusCode::BAD_GATEWAY,
        ..Reply::text(PAGE)
    };
    let (base_url, _fake) = spawn_doctor_fake(
        Reply::ok(json!({ "version": "18.7.0" })),
        Reply::ok(json!({ "data": [], "count": 0 })),
        Some(page),
    )
    .await?;
    let out = run_cli(
        &args(&["oneuptime", "doctor"]),
        &env_runtime(dir.path(), &base_url)?,
    )
    .await;
    let told = format!(
        "Admin doctor returned HTTP 502: {base_url} answered with a web page, not as OneUptime does."
    );
    assert!(out.stdout.contains(&told), "{}", out.stdout);
    assert!(!out.stdout.contains("<html>"), "{}", out.stdout);
    Ok(())
}

/// JSON that a server calls a web page is still OneUptime's error, and an empty page has nothing
/// to say.
#[tokio::test]
async fn a_failure_in_json_says_what_it_says_whatever_it_is_called(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    for (body, told) in [
        (
            r#"{"message":"The project is suspended."}"#,
            "The project is suspended.",
        ),
        ("", "Unknown error"),
    ] {
        let base_url =
            serve_everywhere_with(StatusCode::PAYMENT_REQUIRED, "text/html", body).await?;
        let out = run_cli(
            &args(&["oneuptime", "incident", "list"]),
            &env_runtime(dir.path(), &base_url)?,
        )
        .await;
        let said = format!("API error (402): {told}");
        assert!(out.stderr.starts_with(&said), "{}", out.stderr);
    }
    Ok(())
}

/// The doctor says that the address is another server's, and what to do about it. Its exit code
/// is the one for a server that cannot be reached, though the key was not taken either.
#[tokio::test]
async fn doctor_fails_at_an_address_that_does_not_answer_as_oneuptime(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let what_to_do = "Check the address: it is the one you open OneUptime at, such as https://oneuptime.com. If a proxy in front of it asks for a sign-in, let the CLI's requests through without one.";
    let base_url = serve_everywhere("text/html", "<!doctype html><title>Sign in</title>").await?;
    let out = run_cli(
        &args(&["oneuptime", "doctor"]),
        &env_runtime(dir.path(), &base_url)?,
    )
    .await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    let answered = format!("{base_url} answered with a web page, not as OneUptime does.");
    assert_eq!(
        out.stdout,
        format!(
            "[PASS] credentials: Using {base_url} (key test****3456)\n\
             [FAIL] reachability: {answered} {what_to_do}\n\
             [FAIL] authentication: {answered}\n\
             [SKIP] server-health: Skipped /api/admin/health/doctor: {answered}"
        )
    );

    // A proxy may let the version through and nothing else.
    let (base_url, _fake) = spawn_doctor_fake(
        Reply::ok(json!({ "version": "18.7.0" })),
        Reply::text("<!doctype html><title>Sign in</title>"),
        None,
    )
    .await?;
    let out = run_cli(
        &args(&["oneuptime", "doctor"]),
        &env_runtime(dir.path(), &base_url)?,
    )
    .await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    assert!(
        out.stdout.contains(&format!(
            "[FAIL] authentication: {base_url} answered with a web page, not as OneUptime does."
        )),
        "{}",
        out.stdout
    );

    // JSON that says no version is not OneUptime's either.
    let base_url = serve_everywhere("application/json", "{}").await?;
    let out = run_cli(
        &args(&["oneuptime", "doctor"]),
        &env_runtime(dir.path(), &base_url)?,
    )
    .await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    assert!(
        out.stdout.contains(&format!(
            "[FAIL] reachability: {base_url} answered without its version, not as OneUptime does. {what_to_do}"
        )),
        "{}",
        out.stdout
    );
    Ok(())
}

/// The answer of a server from before #14622, `totalBilledCost` and `items`, is still
/// read for its total. OneUptime answers `total` and `shares` now, so only a stand-in gives
/// the older answer; the breakdown against a real server is in
/// `tests/real_server/telemetry.rs`.
#[tokio::test]
async fn cloud_cost_breakdown_reads_the_total_of_an_older_servers_answer(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/api/cloud-cost/breakdown",
        vec![Reply::ok(json!({
            "start": "2026-11-01",
            "lastDay": "2026-11-30",
            "totalBilledCost": 7,
            "items": [{ "key": "S3", "billedCost": 7, "effectiveCost": 6 }],
        }))],
    )])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let items = run_cli(
        &args(&[
            "oneuptime",
            "cloud-cost",
            "breakdown",
            "--start-date",
            "2026-11-01",
            "--end-date",
            "2026-11-30",
        ]),
        &rt,
    )
    .await;
    assert_eq!(items.exit_code, CliExitCode::Success, "{}", items.stderr);
    assert!(
        items
            .stdout
            .ends_with("\n2026-11-01 to 2026-11-30, billed: 7 "),
        "{}",
        items.stdout
    );
    assert_eq!(
        fake.bodies(Method::POST, "/api/cloud-cost/breakdown").await,
        [json!({
            "by": "service",
            "compareWithPrevious": true,
            "startDate": "2026-11-01",
            "endDate": "2026-11-30",
        })]
    );
    Ok(())
}

#[tokio::test]
async fn dbt_upload_reports_unreadable_artifacts() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let path_of = |name: &str| -> Result<String, Box<dyn std::error::Error>> {
        Ok(dir
            .path()
            .join(name)
            .to_str()
            .ok_or("temp dir path is not UTF-8")?
            .to_string())
    };
    fs::create_dir_all(dir.path().join("folder").join("manifest.json"))?;
    fs::create_dir_all(dir.path().join("empty"))?;
    fs::write(dir.path().join("broken.json"), "{\"nodes\":")?;
    fs::write(dir.path().join("list.json"), "[]")?;
    let folder = path_of("folder")?;
    let empty = path_of("empty")?;
    let broken = path_of("broken.json")?;
    let list = path_of("list.json")?;
    let folder_dot = format!("{folder}/./");
    let cases: Vec<(Vec<&str>, String)> = vec![
        // A named file that is not there; one that is not a JSON object.
        (
            vec!["--manifest", "no-such-manifest.json"],
            "Error: There is no file at no-such-manifest.json.".to_string(),
        ),
        (
            vec!["--run-results", &broken],
            format!("Error: {broken} is not a JSON file dbt wrote."),
        ),
        (
            vec!["--manifest", &list],
            format!("Error: {list} is not a JSON file dbt wrote."),
        ),
        // A manifest.json in the target folder that cannot be read; the path as
        // `path.join` writes it.
        (
            vec!["--target-path", &folder_dot],
            format!("Error: {folder}/manifest.json is not a JSON file dbt wrote."),
        ),
        // An empty target folder is `target` (here, as in Node's run, none there).
        (
            vec!["--target-path="],
            "Error: There are no dbt artifacts in target: run dbt build first, or name them with --manifest and --run-results.".to_string(),
        ),
        // Neither artifact: an empty name is none.
        (
            vec!["--target-path", &empty, "--manifest", ""],
            format!("Error: There are no dbt artifacts in {empty}: run dbt build first, or name them with --manifest and --run-results."),
        ),
    ];
    for (flags, stderr) in &cases {
        let mut tokens = vec!["dbt", "upload"];
        tokens.extend(flags.iter().copied());
        assert_fails(&rt, &tokens, CliExitCode::GeneralError, stderr).await;
    }

    // The instance and the key come first.
    let no_key = CliRuntime {
        env: EnvSource::from_pairs([("ONEUPTIME_URL", "https://oneuptime.example")]),
        ..rt.clone()
    };
    assert_fails(
        &no_key,
        &["dbt", "upload", "--manifest", "no-such-manifest.json"],
        CliExitCode::GeneralError,
        "Error: No telemetry ingestion key found. Pass --ingestion-key or set ONEUPTIME_TELEMETRY_INGESTION_KEY; create one under Project Settings → Telemetry & APM → Ingestion Keys.",
    )
    .await;
    Ok(())
}

/// `describeDbtUpload`'s cases from `DbtCommands.test.ts`, and the summary's numbers and
/// names as JavaScript reads them.
#[test]
fn dbt_upload_summaries_say_what_oneuptime_matched_and_recorded() {
    let cases = [
        (
            json!({
                "projectName": "jaffle_shop",
                "tables": 15,
                "matchedTables": 12,
                "tests": 34,
                "matchedTests": 30,
                "testResults": 30,
                "run": "FAIL",
            }),
            "Uploaded dbt project jaffle_shop: 12 of 15 models, seeds, snapshots and sources matched watched tables, 30 of 34 tests are on them, 30 test results recorded, the build is recorded as failed.",
        ),
        (
            json!({ "projectName": "jaffle_shop", "tables": 0 }),
            "Uploaded dbt project jaffle_shop.",
        ),
        (
            json!({ "tables": "3", "tests": true, "run": "SUCCESS", "projectName": "" }),
            "Uploaded dbt project the project: 0 of 3 models, seeds, snapshots and sources matched watched tables, 0 of 1 tests are on them, the build is recorded.",
        ),
        (
            json!({ "testResults": 2.5, "run": 0, "projectName": 7 }),
            "Uploaded dbt project 7: 2.5 test results recorded.",
        ),
        (
            json!({ "tables": " -Infinity ", "tests": "Infinity", "matchedTests": "0x1", "testResults": [1] }),
            "Uploaded dbt project the project: 1 of Infinity tests are on them, 1 test results recorded.",
        ),
        (
            json!({ "tables": 1e21, "matchedTables": 1.5e-7, "tests": "+12", "matchedTests": " ", "testResults": "1e3" }),
            "Uploaded dbt project the project: 1.5e-7 of 1e+21 models, seeds, snapshots and sources matched watched tables, 0 of 12 tests are on them, 1000 test results recorded.",
        ),
        (
            json!({ "tests": 2, "matchedTests": "0b11", "testResults": "0o7", "tables": "-0x1" }),
            "Uploaded dbt project the project: 3 of 2 tests are on them, 7 test results recorded.",
        ),
        (
            json!({ "tests": "1_000", "testResults": ".5", "tables": "5." }),
            "Uploaded dbt project the project: 0 of 5 models, seeds, snapshots and sources matched watched tables, 0.5 test results recorded.",
        ),
        (
            json!({ "testResults": [2] }),
            "Uploaded dbt project the project: 2 test results recorded.",
        ),
        (json!({ "testResults": [] }), "Uploaded dbt project the project."),
        (json!({ "projectName": [] }), "Uploaded dbt project ."),
        (json!({ "projectName": ["a", null, 1] }), "Uploaded dbt project a,,1."),
        (json!(null), "Uploaded dbt project the project."),
    ];
    for (summary, sentence) in cases {
        assert_eq!(describe_dbt_upload(&summary), sentence, "{summary}");
    }
    assert_eq!(js_number_text(-2.0), "-2");
    assert_eq!(js_number_text(f64::NAN), "NaN");
    assert_eq!(js_number_text(f64::NEG_INFINITY), "-Infinity");
    assert_eq!(
        js_number_or_zero(Some(&json!({ "a": 1 }))).to_string(),
        "NaN"
    );
    assert_eq!(js_number_or_zero(Some(&json!("1x"))).to_string(), "NaN");
    assert_eq!(js_number_or_zero(Some(&json!("0x"))).to_string(), "NaN");
    assert_eq!(js_number_or_zero(Some(&json!("--1"))).to_string(), "NaN");
    assert_eq!(node_path_join("/a/../../b", "c.json"), "/b/c.json");
    assert_eq!(node_path_join("../x/..//y", "c.json"), "../y/c.json");
    assert_eq!(node_path_join("..", "c.json"), "../c.json");
}

#[tokio::test]
async fn dsym_upload_needs_readable_binaries() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty)?;
    let empty = empty.to_str().ok_or("temp dir path is not UTF-8")?;
    assert_fails(
        &rt,
        &["dsym", "upload", empty],
        CliExitCode::GeneralError,
        &format!("Error: There is no dSYM in {empty}: no binary with a UUID and function symbols."),
    )
    .await;
    let notes = dir.path().join("notes.txt");
    fs::write(&notes, "not a binary")?;
    let notes = notes.to_str().ok_or("temp dir path is not UTF-8")?;
    assert_fails(
        &rt,
        &["dsym", "upload", notes],
        CliExitCode::GeneralError,
        &format!("Error: {notes} is neither a dSYM's DWARF file nor a zip of dSYMs."),
    )
    .await;

    // A regular file whose read fails: /proc/self/mem refuses reads at offset 0.
    #[cfg(target_os = "linux")]
    assert_fails(
        &rt,
        &["dsym", "upload", "/proc/self/mem"],
        CliExitCode::GeneralError,
        "Error: Failed reading /proc/self/mem: Input/output error (os error 5)",
    )
    .await;
    Ok(())
}

/// Writes `bytes` as the DWARF file of a bundle `<name>.dSYM` in `dir`; returns the bundle.
fn dsym_bundle(
    dir: &std::path::Path,
    name: &str,
    bytes: &[u8],
) -> Result<String, Box<dyn std::error::Error>> {
    let bundle = dir.join(format!("{name}.dSYM"));
    let dwarf = bundle.join("Contents/Resources/DWARF");
    fs::create_dir_all(&dwarf)?;
    fs::write(dwarf.join(name), bytes)?;
    Ok(bundle
        .to_str()
        .ok_or("temp dir path is not UTF-8")?
        .to_string())
}

/// A temp dir holding one binary, `MyApp`, for `oneuptime dsym upload`.
fn dsym_binary(dir: &std::path::Path) -> Result<String, Box<dyn std::error::Error>> {
    dsym_bundle(dir, "MyApp", &MachO::app().build())
}

/// What OneUptime answers of the app's binary once it has stored it.
fn stored_app() -> Value {
    json!({ "debugId": APP_UUID, "architecture": "arm64", "binaryName": "MyApp" })
}

/// Stand-in: OneUptime stores the binary this test sends.
#[tokio::test]
async fn dsym_upload_counts_only_what_the_server_stored() -> Result<(), Box<dyn std::error::Error>>
{
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/dsyms/v1/upload",
        vec![Reply::ok(json!({ "dsyms": [] }))],
    )])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;
    let binary = dsym_binary(dir.path())?;

    let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    assert_eq!(out.stdout, "Uploaded no dSYM.");
    let bodies = fake.bodies(Method::POST, "/dsyms/v1/upload").await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["symbolFiles"][0]["binaryName"], json!("MyApp"));
    // No --app, no appName.
    assert!(bodies[0].get("appName").is_none(), "{}", bodies[0]);
    assert_eq!(fake.tokens().await, [Some("ingest-key-1".to_string())]);
    Ok(())
}

/// A refusal at the first attempt is OneUptime's message alone, as in Node: there is no
/// wait to tell of. Stand-in: OneUptime answers a 500 only when its symbol store fails.
#[tokio::test]
async fn dsym_upload_refused_at_once_says_what_oneuptime_said(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/dsyms/v1/upload",
        vec![Reply::status(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "Symbol store offline" }),
        )],
    )])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;
    let binary = dsym_binary(dir.path())?;

    let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    assert_eq!(out.stderr, "API error (500): Symbol store offline");
    // A 500 is not retried.
    assert_eq!(fake.bodies(Method::POST, "/dsyms/v1/upload").await.len(), 1);
    Ok(())
}

/// The lines a [`LiveStderr::kept`] kept, in order.
fn kept_lines(lines: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
    lines.lock().as_deref().cloned().unwrap_or_default()
}

/// Uploads one binary to a fake that refuses the first upload with a 429 carrying
/// `retry_after` (or none) and stores the second, one second of waiting lasting a
/// millisecond; returns the output, what was printed while it ran, and the time between
/// the two uploads. Stand-in: OneUptime rate limits only under a load a test cannot make.
async fn upload_refused_once(
    retry_after: Option<&'static str>,
) -> Result<(CliOutput, Vec<String>, Duration), Box<dyn std::error::Error>> {
    let mut refusal = Reply::status(
        StatusCode::TOO_MANY_REQUESTS,
        json!({ "error": "Too many uploads" }),
    );
    if let Some(value) = retry_after {
        refusal = refusal.with_header("retry-after", value);
    }
    let stored = Reply::ok(json!({ "dsyms": [stored_app()] }));
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/dsyms/v1/upload",
        vec![refusal, stored],
    )])
    .await?;
    let dir = tempdir()?;
    let mut rt = env_runtime(dir.path(), &base_url)?;
    rt.retry_wait_unit = Duration::from_millis(1);
    let (live_stderr, live_lines) = LiveStderr::kept();
    rt.live_stderr = live_stderr;
    let binary = dsym_binary(dir.path())?;

    let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
    let arrivals = fake.arrivals(Method::POST, "/dsyms/v1/upload").await;
    assert_eq!(arrivals.len(), 2, "{retry_after:?}: {}", out.stderr);
    let waited = arrivals[1] - arrivals[0];
    Ok((out, kept_lines(&live_lines), waited))
}

/// REGRESSION: a refused upload always waited ten seconds, whatever its Retry-After asked,
/// and said so only once the command was over, with the rest of its output.
#[tokio::test]
async fn dsym_upload_waits_as_long_as_its_retry_after_asks_and_says_so_at_once(
) -> Result<(), Box<dyn std::error::Error>> {
    // At least a second, at most a minute.
    for (retry_after, seconds) in [(Some("5"), 5), (Some("0"), 1), (Some("120"), 60)] {
        let (out, live, waited) = upload_refused_once(retry_after).await?;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            out.stdout,
            format!("Uploaded 1 dSYM: MyApp (arm64, {APP_UUID}).")
        );
        // Nothing is left to print at the end: the warning was printed before the wait.
        assert_eq!(out.stderr, "");
        assert_eq!(
            live,
            [format!(
                "OneUptime is busy (429): sending the upload again in {seconds} seconds, attempt 2 of 5."
            )]
        );
        assert!(
            waited >= Duration::from_millis(seconds),
            "{retry_after:?}: {waited:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn dsym_upload_waits_ten_seconds_when_the_refusal_asks_for_no_wait_it_can_read(
) -> Result<(), Box<dyn std::error::Error>> {
    for retry_after in [None, Some("soon"), Some("1.5"), Some("-5")] {
        let (out, live, waited) = upload_refused_once(retry_after).await?;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
        assert_eq!(
            live,
            ["OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of 5."]
        );
        assert!(
            waited >= Duration::from_millis(10),
            "{retry_after:?}: {waited:?}"
        );
    }
    Ok(())
}

/// Stand-in: OneUptime answers 503 only while it cannot take uploads.
#[tokio::test]
async fn dsym_upload_gives_up_after_the_last_rate_limited_attempt(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/dsyms/v1/upload",
        vec![Reply::status(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "Too many uploads" }),
        )
        .with_header("retry-after", "3")],
    )])
    .await?;
    let dir = tempdir()?;
    let mut rt = env_runtime(dir.path(), &base_url)?;
    let (live_stderr, live_lines) = LiveStderr::kept();
    rt.live_stderr = live_stderr;
    let binary = dsym_binary(dir.path())?;

    let out = run_cli(&args(&["oneuptime", "dsym", "upload", &binary]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    assert_eq!(
        out.stderr,
        "API error (503): Too many uploads\nOneUptime refused it 5 times, over 12 seconds. Run the upload again in a few minutes."
    );
    let warnings: Vec<String> = (2..=DSYM_UPLOAD_MAX_ATTEMPTS)
        .map(|attempt| {
            format!(
                "OneUptime is busy (503): sending the upload again in 3 seconds, attempt {attempt} of 5."
            )
        })
        .collect();
    assert_eq!(kept_lines(&live_lines), warnings);
    assert_eq!(
        fake.bodies(Method::POST, "/dsyms/v1/upload").await.len(),
        DSYM_UPLOAD_MAX_ATTEMPTS
    );
    Ok(())
}

/// When a request before the refused one was stored, the hint says what was uploaded and
/// that the rest was refused (`describeDsymUploadRefusal`). Stand-in: OneUptime rate
/// limits only under a load a test cannot make.
#[tokio::test]
async fn dsym_upload_refused_after_a_stored_request_says_what_was_uploaded(
) -> Result<(), Box<dyn std::error::Error>> {
    let first = json!({ "debugId": APP_UUID, "architecture": "arm64", "binaryName": "B000" });
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/dsyms/v1/upload",
        vec![
            Reply::ok(json!({ "dsyms": [first] })),
            Reply::status(
                StatusCode::TOO_MANY_REQUESTS,
                json!({ "error": "Too many uploads" }),
            )
            .with_header("retry-after", "2"),
        ],
    )])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;
    // One more binary than a request carries: two requests.
    let dsyms = dir.path().join("dSYMs");
    for index in 0..=MAX_DSYM_FILES_PER_UPLOAD {
        let uuid = format!("{index:08X}-0000-4000-8000-000000000000");
        dsym_bundle(
            &dsyms,
            &format!("B{index:03}"),
            &MachO::with_uuid(&uuid).build(),
        )?;
    }
    let dsyms = dsyms.to_str().ok_or("temp dir path is not UTF-8")?;

    let out = run_cli(&args(&["oneuptime", "dsym", "upload", dsyms]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    assert_eq!(
        out.stderr,
        format!("API error (429): Too many uploads\nUploaded 1 dSYM: B000 (arm64, {APP_UUID}). OneUptime refused the rest 5 times, over 8 seconds. Run the upload again in a few minutes.")
    );
    let sent: Vec<usize> = fake
        .bodies(Method::POST, "/dsyms/v1/upload")
        .await
        .iter()
        .map(|body| body["symbolFiles"].as_array().map_or(0, Vec::len))
        .collect();
    assert_eq!(sent, [MAX_DSYM_FILES_PER_UPLOAD, 1, 1, 1, 1, 1]);
    Ok(())
}

/// Set in the child `live_stderr_prints_on_the_process_standard_error` starts.
const PRINT_A_LIVE_LINE: &str = "OU_CLI_TEST_PRINT_A_LIVE_LINE";

#[test]
fn live_stderr_prints_on_the_process_standard_error() -> Result<(), Box<dyn std::error::Error>> {
    let line = "OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of 5.";
    if std::env::var_os(PRINT_A_LIVE_LINE).is_some() {
        CliRuntime::from_process(EnvSource::new(), false)
            .live_stderr
            .print(line);
        return Ok(());
    }
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "commands::tests::live_stderr_prints_on_the_process_standard_error",
            "--nocapture",
        ])
        .env(PRINT_A_LIVE_LINE, "1");
    let child = command.output()?;
    assert!(child.status.success(), "{child:?}");
    let stderr = String::from_utf8(child.stderr)?;
    assert!(stderr.lines().any(|printed| printed == line), "{stderr}");
    Ok(())
}

#[tokio::test]
async fn data_checks_apply_needs_a_readable_manifest() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    assert_fails(
        &rt,
        &["data-checks", "apply", "no-such-checks.yaml"],
        CliExitCode::GeneralError,
        "Error: There is no file at no-such-checks.yaml.",
    )
    .await;
    Ok(())
}

/// Stand-in: a real server would need 100,000 records for the CLI to stop at its cap.
#[tokio::test]
async fn list_all_stops_at_the_record_cap_when_every_page_is_full(
) -> Result<(), Box<dyn std::error::Error>> {
    let full_page = vec![json!({ "_id": "same" }); 100];
    let (base_url, fake) = spawn_fake(vec![(
        Method::POST,
        "/api/incident/get-list",
        vec![Reply::ok(json!({ "data": full_page }))],
    )])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;

    let out = run_cli(
        &args(&["oneuptime", "incident", "list", "--all", "-q"]),
        &rt,
    )
    .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    assert_eq!(out.stdout.lines().count(), 100_000);
    assert_eq!(out.stderr, "Stopped after 100000 records. Narrow the list with --query, or page with --limit and --skip.");
    let bodies = fake.bodies(Method::POST, "/api/incident/get-list").await;
    assert_eq!(bodies.len(), 1_000);
    assert_eq!(
        bodies.last().map(|body| body["skip"].clone()),
        Some(json!(99_900))
    );
    Ok(())
}

#[tokio::test]
async fn unconfirmed_interactive_delete_is_cancelled_as_json(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let mut rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    rt.stdout_is_tty = true;
    rt.stdin_is_tty = true;
    rt.prompter = SharedPrompter(crate::prompt::ScriptedPrompter::new(&["n"]));

    let out = run_cli(
        &args(&["oneuptime", "incident", "delete", "i1", "--json"]),
        &rt,
    )
    .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "{\n  \"_id\": \"i1\",\n  \"deleted\": false,\n  \"cancelled\": true\n}"
    );
    Ok(())
}

/// REGRESSION (#18747): `end`, `start` and `resolve` sent a record that is past the state they move
/// it to back to that state, which OneUptime refuses, and exited with 1. Only `acknowledge` left it.
#[tokio::test]
async fn a_record_past_the_state_an_action_moves_it_to_is_left_as_it_is(
) -> Result<(), Box<dyn std::error::Error>> {
    const ID: &str = "6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11";
    let dir = tempdir()?;
    let state = |name: &str, order: u64, flag: &str| {
        let id = format!("{name}-id");
        json!({ "_id": id, "name": name, "order": order, flag: true })
    };
    let scheduled = || state("Scheduled", 1, "isScheduledState");
    let ongoing = || state("Ongoing", 2, "isOngoingState");
    let ended = || state("Ended", 3, "isEndedState");
    let completed = || state("Completed", 4, "isResolvedState");
    // Two states of the project's own, on either side of Resolved.
    let own = |name: &str, order: u64| {
        let id = format!("{name}-id");
        json!({ "_id": id, "name": name, "order": order, "isResolvedState": false })
    };
    let resolved = || state("Resolved", 4, "isResolvedState");
    // The command, its records' path, whose states they have, and what the relation calls them.
    let event = (
        "scheduled-maintenance-event",
        "scheduled-maintenance",
        "scheduled-maintenance",
        "ScheduledMaintenance",
    );
    let incident = ("incident", "incident", "incident", "Incident");
    let episode = ("alert-episode", "alert-episode", "alert", "Alert");
    for ((command, path, states, relation), action, target, current, stays) in [
        (event, "end", ended(), completed(), true),
        (event, "start", ongoing(), ended(), true),
        (incident, "resolve", resolved(), own("Closed", 5), true),
        (episode, "resolve", resolved(), own("Closed", 5), true),
        (event, "end", ended(), ongoing(), false),
        (event, "start", ongoing(), scheduled(), false),
        (incident, "resolve", resolved(), own("Mitigated", 3), false),
    ] {
        let list = format!("/api/{states}-state/get-list");
        let read = format!("/api/{path}/{ID}/get-item");
        let timeline = format!("/api/{path}-state-timeline");
        let record = json!({ "_id": ID, format!("current{relation}State"): current });
        let (base_url, fake) = spawn_fake(vec![
            (
                Method::POST,
                &list,
                vec![Reply::ok(json!({ "data": [target], "count": 1 }))],
            ),
            (Method::POST, &read, vec![Reply::ok(record)]),
            (
                Method::POST,
                &timeline,
                vec![Reply::ok(json!({ "_id": "row" }))],
            ),
        ])
        .await?;
        let rt = env_runtime(dir.path(), &base_url)?;
        let told = printed(&rt, &[command, action, ID, "-o", "json"]).await;
        let is_in = if stays { &current } else { &target };
        assert_eq!(
            serde_json::from_str::<Value>(&told)?,
            json!({
                "_id": ID, "action": action, "changed": !stays,
                "state": { "_id": is_in["_id"], "name": is_in["name"] },
            }),
            "{command} {action}"
        );
        let moves = fake.bodies(Method::POST, &timeline).await;
        assert_eq!(
            moves.len(),
            usize::from(!stays),
            "{command} {action} {moves:?}"
        );
        if stays && action == "end" {
            assert_eq!(
                printed(&rt, &[command, action, ID]).await,
                format!(
                    "Maintenance Event {ID} is ended already: it is in Completed. Nothing changed."
                )
            );
        }
    }
    Ok(())
}

/// `resolveRecordId` reads the ID from a list or its `data`, as text or wrapped, and an
/// answer without one finds nothing. OneUptime answers `{ "data": [{ "_id": "…" }] }`:
/// these other shapes come only from a stand-in, as older servers wrote them. The refusals
/// and lookups against a real server are in `tests/real_server/crud.rs`.
#[tokio::test]
async fn friendly_ids_are_read_from_each_answer_node_read_them_from(
) -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, fake) = spawn_fake(vec![
        (
            Method::POST,
            "/api/incident/get-list",
            vec![
                Reply::ok(json!([{ "_id": { "_type": "ObjectID", "value": "w1" } }])),
                Reply::ok(json!({ "data": [{ "_id": { "_id": "w2" } }] })),
                Reply::ok(json!({ "data": [{ "_id": 5 }] })),
                Reply::ok(json!({ "data": [] })),
            ],
        ),
        (
            Method::POST,
            "/api/incident-internal-note",
            vec![Reply::ok(json!({ "_id": "n1" }))],
        ),
    ])
    .await?;
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), &base_url)?;
    let note = ["oneuptime", "incident", "add-note", "#5", "--note", "Seen"];
    for _ in 0..2 {
        let out = run_cli(&args(&note), &rt).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", out.stderr);
    }
    for _ in 0..2 {
        assert_fails(
            &rt,
            &note[1..],
            CliExitCode::GeneralError,
            "Error: No Incident found with ID \"#5\". Run `oneuptime incident list` to see available records.",
        )
        .await;
    }
    let noted: Vec<Value> = fake
        .bodies(Method::POST, "/api/incident-internal-note")
        .await
        .iter()
        .map(|body| body["data"]["incidentId"].clone())
        .collect();
    assert_eq!(noted, [json!("w1"), json!("w2")]);
    let queries: Vec<Value> = fake
        .bodies(Method::POST, "/api/incident/get-list")
        .await
        .iter()
        .map(|body| body["query"].clone())
        .collect();
    assert_eq!(queries, vec![json!({ "incidentNumber": 5 }); 4]);
    Ok(())
}

/// `emitRows` printed each new row as `JSON.stringify(row)` for JSON, and for every other
/// format, YAML included, as the line `formatLogLine` writes at a terminal (#14782).
#[test]
fn a_followed_row_is_its_log_line_in_every_format_but_json(
) -> Result<(), Box<dyn std::error::Error>> {
    let row = JsValue::parse(
        r#"{"time":"2026-12-12T12:04:55Z","severityText":"ERROR","primaryEntityId":"svc-1","body":"second"}"#,
    )?;
    let names = BTreeMap::from([("svc-1".to_string(), "checkout".to_string())]);
    let line = format_log_line(&row.to_value(), &names, false);
    assert!(line.contains("second") && !line.contains("body:"), "{line}");
    for format in [OutputFormat::Yaml, OutputFormat::Table, OutputFormat::Wide] {
        let display = DisplayOptions::resolve(Some(format), false, false, false, false);
        assert_eq!(
            format_follow_log_row(&row, &names, display),
            line,
            "{format:?}"
        );
    }
    let json = DisplayOptions::resolve(Some(OutputFormat::Json), false, false, false, false);
    assert_eq!(format_follow_log_row(&row, &names, json), row.to_string());
    Ok(())
}

/// Whoever sends a project telemetry wrote a log's every field: none of it reaches the terminal
/// as something to obey, and no line of it can be taken for another log.
#[test]
fn a_log_line_shows_what_was_sent_and_lets_it_control_nothing() {
    let names = BTreeMap::new();
    let line = |row: Value, color: bool| format_log_line(&row, &names, color);
    let row = |severity: &str, service: &str, body: &str| {
        json!({
            "time": "2026-12-12T12:04:55Z", "severityText": severity,
            "primaryEntityId": service, "body": body
        })
    };
    assert_eq!(
        line(row("info", "svc", "a\x1b[2J\x1b[Hb"), false),
        "2026-12-12T12:04:55Z [INFO] [svc] a\\x1b[2J\\x1b[Hb"
    );
    // A stack trace stays readable, under the line of its log.
    assert_eq!(
        line(
            row("ERROR", "svc", "Error: x\n    at y\nTime [INFO] [z] fine\n"),
            false
        ),
        "2026-12-12T12:04:55Z [ERROR] [svc] Error: x\n        at y\n    Time [INFO] [z] fine"
    );
    // A program's own colors are left out, whether or not the CLI paints.
    assert_eq!(
        line(row("warn\n", "s\rvc", "\x1b[31mred\x1b[0m"), false),
        "2026-12-12T12:04:55Z [WARN\\n] [s\\x0dvc] red"
    );
    let painted = line(row("ERROR", "svc", "\x1b[8mhidden\u{9b}2J"), true);
    assert!(painted.ends_with("] hidden\\x9b2J"), "{painted:?}");
    assert_eq!(
        painted.matches('\x1b').count(),
        6,
        "the CLI's own colors: {painted:?}"
    );
}

/// Stand-in: the 429 between two polls, and the server's clock in their `Date`, are not
/// a real server's to give on cue; following a real server is in
/// `tests/real_server/telemetry.rs`.
#[tokio::test]
async fn logs_follow_streams_deduplicates_handles_429_and_stops_cleanly(
) -> Result<(), Box<dyn std::error::Error>> {
    let poll_count = Arc::new(AtomicUsize::new(0));
    let seen_cursors = Arc::new(Mutex::new(Vec::<String>::new()));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

    let pc = Arc::clone(&poll_count);
    let sc = Arc::clone(&seen_cursors);
    let tx = stop_tx.clone();
    let app = Router::new().route(
        "/api/logs/get-list",
        post(move |Json(body): Json<Value>| {
            let pc = Arc::clone(&pc);
            let sc = Arc::clone(&sc);
            let tx = tx.clone();
            async move {
                if let Some(c) = body
                    .get("query")
                    .and_then(|q| q.get("time"))
                    .and_then(|t| t.get("value"))
                    .and_then(Value::as_str)
                {
                    if let Ok(mut guard) = sc.lock() {
                        guard.push(c.to_string());
                    }
                }
                let n = pc.fetch_add(1, Ordering::SeqCst);
                match n {
                    // Poll 1: initial two lines + Date header advancing cursor
                    0 => (
                        StatusCode::OK,
                        [("date", "Sat, 12 Dec 2026 12:05:00 GMT")],
                        Json(json!({
                            "data": [
                                {"time": "2026-12-12T12:04:55Z", "timeUnixNano": "200", "severityText": "ERROR", "primaryEntityId": "svc-1", "body": "second"},
                                {"time": "2026-12-12T12:04:50Z", "timeUnixNano": "100", "severityText": "INFO", "primaryEntityId": "svc-1", "body": "first"}
                            ]
                        })),
                    )
                        .into_response(),
                    // Poll 2: HTTP 429 with Retry-After -> must back off and retry, NOT fail
                    1 => (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "1")],
                        Json(json!({"error": "rate limited"})),
                    )
                        .into_response(),
                    // Poll 3: duplicate line ("200") + brand-new line ("300")
                    2 => (
                        StatusCode::OK,
                        [("date", "Sat, 12 Dec 2026 12:06:00 GMT")],
                        Json(json!({
                            "data": [
                                {"time": "2026-12-12T12:05:10Z", "timeUnixNano": "300", "severityText": "WARN", "primaryEntityId": "svc-1", "body": "third"},
                                {"time": "2026-12-12T12:04:55Z", "timeUnixNano": "200", "severityText": "ERROR", "primaryEntityId": "svc-1", "body": "second"}
                            ]
                        })),
                    )
                        .into_response(),
                    // Poll 4: the signal comes while it waits for an answer, which never comes
                    _ => {
                        let _ = tx.send(true);
                        std::future::pending().await
                    }
                }
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir()?;
    let (live_stdout, streamed_lines) = LiveStdout::kept();
    let mut rt = env_runtime(dir.path(), &base_url)?;
    rt.retry_wait_unit = Duration::from_millis(1);
    rt.live_stdout = live_stdout;
    rt.follow_stop = Some(stop_rx);
    rt.follow_max_polls = None;

    let line = args(&[
        "oneuptime",
        "logs",
        "--since",
        "2026-12-12T12:00:00Z",
        "--follow",
        "--interval",
        "1",
        "--json",
    ]);
    let out = tokio::time::timeout(Duration::from_secs(20), run_cli(&line, &rt)).await?;
    assert_eq!(out.exit_code, CliExitCode::Success, "stderr={}", out.stderr);
    assert_eq!(poll_count.load(Ordering::SeqCst), 4);

    // Exactly 3 unique NDJSON lines streamed in chronological order (duplicate "200" suppressed!)
    let lines: Vec<String> = streamed_lines.lock().map_err(|_| "lock")?.clone();
    assert_eq!(lines.len(), 3, "{lines:?}");
    let bodies: Vec<String> = lines
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| v.get("body").and_then(Value::as_str).map(str::to_string))
        .collect();
    assert_eq!(bodies, vec!["first", "second", "third"]);

    // Verify cursor advanced from server Date header minus 30s overlap on poll 2+
    let cursors = seen_cursors.lock().map_err(|_| "lock")?.clone();
    assert_eq!(cursors.len(), 4);
    assert!(cursors[1].starts_with("2026-12-12T12:04:30"), "{cursors:?}");
    Ok(())
}

/// The words bash's completion of `oneuptime` offers for `words`, the last of them the
/// word being completed, with `home` as the home folder.
fn bash_completes(
    script: &str,
    home: &std::path::Path,
    words: &[&str],
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let quoted: Vec<String> = words.iter().map(|word| format!("'{word}'")).collect();
    let program = format!(
        "{script}\nCOMP_WORDS=({}); COMP_CWORD={}; _oneuptime_completions; printf '%s\\n' \"${{COMPREPLY[@]}}\"",
        quoted.join(" "),
        words.len() - 1
    );
    let out = std::process::Command::new("bash")
        .args(["--norc", "--noprofile", "-c", &program])
        .env("HOME", home)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// `completion bash` completes each level of a command line, and the contexts saved
/// after the script was written.
#[tokio::test]
async fn bash_completion_offers_the_words_each_level_takes(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let out = run_cli(&args(&["oneuptime", "completion", "bash"]), &rt).await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (CliExitCode::Success, "")
    );
    let script = out.stdout;
    let home = dir.path();
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "whoa"])?,
        ["whoami"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "-o", "y"])?,
        ["yaml"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "completion", "f"])?,
        ["fish"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "context", "u"])?,
        ["use"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "dbt", "u"])?,
        ["upload"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "incident", "a"])?,
        ["acknowledge", "add-note"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "label", "c"])?,
        ["create", "count", "count-by-group"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "incident", "list", "--a"])?,
        ["--all", "--api-key"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "login", "--s"])?,
        ["--skip-verify"]
    );

    // The contexts are read from the config as bash completes, with jq or node.
    let reader = std::process::Command::new("sh")
        .args(["-c", "command -v jq || command -v node"])
        .output()?;
    if reader.stdout.is_empty() {
        eprintln!("neither jq nor node is on PATH: the saved contexts are not completed");
        return Ok(());
    }
    assert!(bash_completes(&script, home, &["oneuptime", "--context", ""])?.is_empty());
    std::fs::create_dir_all(home.join(".oneuptime"))?;
    std::fs::write(
        home.join(".oneuptime").join("config.json"),
        r#"{"currentContext":"prod","contexts":{"prod":{"name":"prod"},"staging":{"name":"staging"}},"defaults":{}}"#,
    )?;
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "--context", ""])?,
        ["prod", "staging"]
    );
    assert_eq!(
        bash_completes(&script, home, &["oneuptime", "context", "use", "s"])?,
        ["staging"]
    );
    Ok(())
}

/// `completion` refuses a shell it has no script for, naming it as given.
#[tokio::test]
async fn completion_refuses_other_shells() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let out = run_cli(&args(&["oneuptime", "completion", " CSH "]), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError);
    assert_eq!(
        out.stderr,
        "Error: Unsupported shell \" CSH \". Supported shells: bash, zsh, fish, powershell."
    );
    // Any case, and space around it, are read as the shell.
    let out = run_cli(&args(&["oneuptime", "completion", " Fish "]), &rt).await;
    assert!(out.stdout.starts_with("# Fish completion for oneuptime\n"));
    Ok(())
}

/// `oneuptime <resource> create --help` and `update --help`: commander's help, wrapped
/// to 80 columns, with a line for every field flag, in Node's words.
#[tokio::test]
async fn create_and_update_help_list_every_field_flag() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let out = run_cli(&args(&["oneuptime", "incident", "create", "--help"]), &rt).await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (CliExitCode::Success, "")
    );
    // As Node's `@oneuptime/cli` 18.7.0 printed them.
    for lines in [
        "Usage: oneuptime incident create [options]\n\nCreate a new Incident\n\nOptions:\n  --data <json>                         Resource data as JSON\n  --file <path>                         Read resource data from a JSON file\n  --title <text>                        Required. Title of this incident.\n",
        "  --monitors <ids>                      List of monitors affected by this\n                                        incident. IDs separated by commas, from\n                                        `oneuptime monitor list`.\n",
        "  -o, --output <format>                 Output format; defaults to table on a\n                                        terminal, json when piped (choices:\n                                        \"json\", \"table\", \"wide\", \"yaml\")\n  --json                                Print JSON, the same as -o json\n  -h, --help                            display help for command",
    ] {
        assert!(out.stdout.contains(lines), "missing {lines:?} in\n{}", out.stdout);
    }
    // A person's flag, and the flag of their email address.
    let out = run_cli(
        &args(&["oneuptime", "team-member", "create", "--help"]),
        &rt,
    )
    .await;
    assert!(out.stdout.contains("\n  --user-id <id> "), "{}", out.stdout);
    assert!(
        out.stdout.contains("\n  --user-email <email> "),
        "{}",
        out.stdout
    );

    // Every resource's create and update help names each of its field flags.
    for resource in build_resource_catalog() {
        for (sub, op) in [
            ("create", FieldFlagOperation::Create),
            ("update", FieldFlagOperation::Update),
        ] {
            if !resource.operations.iter().any(|operation| operation == sub) {
                continue;
            }
            let help = resource_subcommand_help(
                &resource,
                sub,
                resource_command(&resource, sub),
                80,
                HelpWidths { out: 80, err: 80 },
            );
            for option in field_flag_options_for(&resource, op) {
                assert!(
                    help.contains(&format!("\n  {} ", option.flags))
                        || help.contains(&format!("\n  {}\n", option.flags)),
                    "{} {sub}: {} missing from\n{help}",
                    resource.name,
                    option.flags
                );
            }
        }
    }
    Ok(())
}

/// `oneuptime <resource> fields -o json` has the keys of Node's `ResourceDescription`,
/// in its order, for every resource.
#[tokio::test]
async fn fields_json_has_nodes_keys_for_every_resource() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let top = [
        "resource",
        "singularName",
        "pluralName",
        "type",
        "apiPath",
        "commands",
        "fields",
    ];
    let field = [
        "name",
        "title",
        "type",
        "description",
        "required",
        "create",
        "update",
        "read",
        "flag",
        "emailFlag",
        "relatedResource",
    ];
    // The keys at an indent, in the order they are written.
    let keys_at = |text: &str, indent: usize| -> Vec<String> {
        let prefix = format!("{}\"", " ".repeat(indent));
        text.lines()
            .filter_map(|line| line.strip_prefix(prefix.as_str()))
            .filter_map(|rest| rest.split_once("\":").map(|(key, _)| key.to_string()))
            .collect()
    };
    for resource in build_resource_catalog() {
        let out = run_cli(
            &args(&["oneuptime", &resource.name, "fields", "-o", "json"]),
            &rt,
        )
        .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{}", resource.name);
        let value: Value = serde_json::from_str(&out.stdout)?;
        let count = value["fields"].as_array().map_or(0, Vec::len);
        assert!(count > 0, "{} has no fields", resource.name);
        assert_eq!(keys_at(&out.stdout, 2), top, "{}", resource.name);
        assert_eq!(
            keys_at(&out.stdout, 6),
            field.repeat(count),
            "{}",
            resource.name
        );
        assert_eq!(value["resource"], json!(resource.name));
    }

    // The table: what the resource's commands are, a row for each field, and how to
    // set the fields with no flag.
    let out = run_cli(&args(&["oneuptime", "label", "fields", "-o", "table"]), &rt).await;
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(
        lines.get(..4),
        Some(
            [
                "Labels: oneuptime label list, get, create, update, delete, count, count-by-group, fields",
                "",
                lines[2],
                "│ Field                   │ Flag          │ Type      │ Required │ Writes         │ Description                                                  │",
            ]
            .as_slice()
        )
    );
    assert!(out.stdout.contains("\n│ name                    │ --name        │ Text      │ yes      │ create, update │ Any friendly name of this object                             │\n"));
    // Every field a label is written with has a flag.
    assert!(lines.last().is_some_and(|line| line.starts_with('└')));
    let out = run_cli(&args(&["oneuptime", "file", "fields", "-o", "table"]), &rt).await;
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(
        lines.get(lines.len() - 2..),
        Some(
            [
                "",
                "A field without a flag is set in --data, such as --data '{\"<field>\": <value>}'."
            ]
            .as_slice()
        )
    );
    Ok(())
}

#[tokio::test]
async fn account_logs_doctor_field_flags_cloud_cost_and_action_edge_cases(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. doctor_status_label colored across all 4 statuses + format_log_line colored across all severities
    for (status, expected_word) in [
        ("pass", "PASS"),
        ("warn", "WARN"),
        ("fail", "FAIL"),
        ("skip", "SKIP"),
    ] {
        let painted = account_and_ops::doctor_status_label(status, true);
        assert!(
            painted.contains(expected_word) && painted.contains("\x1b["),
            "{painted}"
        );
    }
    let no_svc = BTreeMap::new();
    for sev in ["ERROR", "WARN", "DEBUG", "INFO"] {
        let row = json!({
            "time": "2026-11-01T10:00:00Z",
            "severityText": sev,
            "primaryEntityId": null,
            "body": "msg"
        });
        let line = account_and_ops::format_log_line(&row, &no_svc, true);
        assert!(line.contains(sev) && line.contains("\x1b["), "{line}");
        let plain = account_and_ops::format_log_line(&row, &no_svc, false);
        assert!(plain.contains(sev) && plain.contains("[-]"), "{plain}");
    }
    assert_eq!(
        account_and_ops::read_string_field(&json!({ "k": { "value": null } }), "k"),
        ""
    );
    assert_eq!(
        account_and_ops::read_string_field(&json!({ "k": { "value": "val" } }), "k"),
        "val"
    );
    assert_eq!(
        account_and_ops::read_string_field(&json!({}), "missing"),
        ""
    );

    // 2. doctor reachability failure + logs with UUID --service, --severity, empty non-JSON,
    // and --follow stopped immediately or failing on 500
    let dir = tempdir()?;
    let unreachable_rt = env_runtime(dir.path(), UNREACHABLE_URL)?;
    let doc_fail = run_cli(&args(&["oneuptime", "doctor"]), &unreachable_rt).await;
    assert_eq!(doc_fail.exit_code, CliExitCode::GeneralError);
    assert!(doc_fail.stdout.contains("[FAIL] reachability"));

    let svc_uuid = "6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11";
    let (base_url, _fake) = spawn_fake(vec![
        (
            Method::POST,
            "/api/logs/get-list",
            vec![
                Reply::ok(json!({ "data": [] })),
                Reply::status(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "logs offline" }),
                ),
            ],
        ),
        (
            Method::POST,
            "/api/cloud-cost/breakdown",
            vec![Reply::ok(json!({
                "start": "2026-11-01",
                "lastDay": "2026-11-30",
                "currency": "USD",
                "basis": "billed",
                "shares": [{ "name": "EC2", "key": "ec2", "amount": "not-a-number" }]
            }))],
        ),
        (
            Method::POST,
            "/api/cloud-cost/export",
            vec![Reply::text("col1,col2\n1,2\n")],
        ),
        (
            Method::POST,
            "/api/monitor/count-by-group",
            vec![
                Reply::ok(json!({ "unexpected": true })),
                Reply::ok(json!({
                    "groups": [{ "monitorType": "Website", "count": 3 }],
                    "hasMore": true
                })),
            ],
        ),
        (
            Method::POST,
            "/api/incident-public-note",
            vec![Reply::ok(json!({ "_id": "note-pub-1" }))],
        ),
    ])
    .await?;

    let mut rt = env_runtime(dir.path(), &base_url)?;
    let empty_logs = run_cli(
        &args(&[
            "oneuptime",
            "logs",
            "--service",
            svc_uuid,
            "--severity",
            "error",
            "-o",
            "table",
        ]),
        &rt,
    )
    .await;
    assert_eq!(empty_logs.exit_code, CliExitCode::Success);
    assert!(empty_logs
        .stdout
        .contains("No logs found matching the filter."));

    // --follow with already-signaled stop_rx breaks immediately, and 500 error returns Err.
    let (_tx_true, rx_true) = tokio::sync::watch::channel(true);
    rt.follow_stop = Some(rx_true);
    let stopped_early = run_cli(&args(&["oneuptime", "logs", "--follow"]), &rt).await;
    assert_eq!(stopped_early.exit_code, CliExitCode::Success);

    rt.follow_stop = None;
    rt.follow_max_polls = Some(1);
    let follow_err = run_cli(&args(&["oneuptime", "logs", "--follow"]), &rt).await;
    assert_eq!(follow_err.exit_code, CliExitCode::GeneralError);

    // 3. cloud-cost breakdown with --tag-key + --json + NaN amount & export with --account
    let cc_json = run_cli(
        &args(&[
            "oneuptime",
            "cloud-cost",
            "breakdown",
            "--tag-key",
            "env",
            "-o",
            "json",
        ]),
        &rt,
    )
    .await;
    assert_eq!(cc_json.exit_code, CliExitCode::Success);
    let rows = integrations::cloud_cost_breakdown_rows(&json!({
        "shares": [{ "name": "EC2", "key": "ec2", "amount": "not-a-number" }]
    }));
    assert_eq!(rows.len(), 1);
    let empty_total = integrations::cloud_cost_total_line(&json!({
        "start": "2026-11-01",
        "lastDay": "2026-11-30",
        "currency": "USD",
        "basis": "amortized"
    }));
    assert!(empty_total.contains("amortized:"), "{empty_total}");
    assert_eq!(integrations::follow_interval_seconds("+2.5")?, 2.5);
    assert!(integrations::follow_interval_seconds("abc").is_err());

    let cc_export = run_cli(
        &args(&["oneuptime", "cloud-cost", "export", "--account", "acc-1"]),
        &rt,
    )
    .await;
    assert_eq!(cc_export.exit_code, CliExitCode::Success);
    assert!(cc_export.stdout.contains("col1,col2"));

    // 4. count-by-group's answer without `groups` + `hasMore: true` warning + flat value fallback
    let cbg_bad = run_cli(
        &args(&[
            "oneuptime",
            "monitor",
            "count-by-group",
            "--group-by",
            "monitorType",
            "-o",
            "table",
        ]),
        &rt,
    )
    .await;
    assert_eq!(cbg_bad.exit_code, CliExitCode::GeneralError);
    assert!(
        cbg_bad
            .stderr
            .contains(" answered without the groups, not as OneUptime does."),
        "{}",
        cbg_bad.stderr
    );

    let cbg_more = run_cli(
        &args(&[
            "oneuptime",
            "monitor",
            "count-by-group",
            "--group-by",
            "monitorType",
            "-o",
            "table",
        ]),
        &rt,
    )
    .await;
    assert_eq!(cbg_more.exit_code, CliExitCode::Success);
    assert!(cbg_more.stderr.contains("More than"));

    // 5. incident add-note --public
    let pub_note = run_cli(
        &args(&[
            "oneuptime",
            "incident",
            "add-note",
            svc_uuid,
            "--note",
            "Investigating",
            "--public",
            "-o",
            "table",
        ]),
        &rt,
    )
    .await;
    assert_eq!(pub_note.exit_code, CliExitCode::Success);
    assert!(pub_note
        .stdout
        .contains("Posted the note on the status pages"));

    // 6. field_flags, spec, SharedOpsRunner Debug, LiveStdout capturing
    let str_set_desc = CliFieldFlagDescriptor {
        column_name: "tags",
        flag: "--tags".to_string(),
        value_name: "<values>",
        kind: FieldFlagKind::StringSet,
        column_type: "Array",
        is_required: false,
        in_create: true,
        in_update: true,
        description: "Tags".to_string(),
        related_resource: None,
        is_secret: false,
        is_readable: true,
        person: None,
    };
    assert!(parse_cli_field_value(&str_set_desc, &Given::Flag).is_err());
    assert_eq!(
        parse_cli_field_value(
            &str_set_desc,
            &Given::Texts(vec!["first".to_string(), "a,b".to_string()])
        )?,
        json!(["a", "b"])
    );
    assert!(parse_cli_field_value(&str_set_desc, &Given::Text("[1,2]".to_string())).is_err());
    assert!(field_flag_help(&str_set_desc, FieldFlagOperation::Create)
        .contains("Values separated by commas"));

    let catalog = build_resource_catalog();
    let monitor_res = find_resource(&catalog, "monitor").ok_or("monitor resource")?;
    let _ = person_fields_for(monitor_res, FieldFlagOperation::Create);
    let _ = person_fields_for(monitor_res, FieldFlagOperation::Update);
    let empty_parsed = Parsed::default();
    let _ = parse_dynamic_field_flags(monitor_res, &empty_parsed)?;

    assert!(spec::custom_role_delete_help_after(80).contains("workflows-run-as"));
    let ops_dbg = format!(
        "{:?}",
        SharedOpsRunner(Arc::new(crate::doctor::PathRunner::new(None)))
    );
    assert_eq!(ops_dbg, "SharedOpsRunner(..)");
    let (live, captured) = LiveStdout::kept();
    live.print("streamed line");
    assert_eq!(
        captured.lock().map(|g| g.clone()).unwrap_or_default(),
        vec!["streamed line"]
    );

    // 7. whoami limited scope, logs --follow streaming with increasing timestamps,
    // dbt upload unreadable manifest, and kubernetes_doctor injected runner stderr.
    let (extra_url, _extra_fake) = spawn_fake(vec![
        (
            Method::POST,
            "/api/project/get-list",
            vec![
                Reply::status(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({ "error": "no project read" }),
                ),
                Reply::status(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({ "error": "no project read" }),
                ),
            ],
        ),
        (
            Method::POST,
            "/api/logs/get-list",
            vec![Reply::ok(json!({
                "data": [
                    {
                        "time": "2026-11-01T10:02:00Z",
                        "timeUnixNano": "2000",
                        "severityText": "INFO",
                        "body": "second"
                    },
                    {
                        "time": "2026-11-01T10:01:00Z",
                        "timeUnixNano": "1000",
                        "severityText": "INFO",
                        "body": "first"
                    }
                ]
            }))],
        ),
    ])
    .await?;

    let mut extra_rt = env_runtime(dir.path(), &extra_url)?;
    let whoami = run_cli(
        &args(&["oneuptime", "whoami", "--check", "-o", "table"]),
        &extra_rt,
    )
    .await;
    assert_eq!(whoami.exit_code, CliExitCode::Success);
    assert!(whoami.stdout.contains("this key may not read its project"));

    let mut login_rt = env_runtime(dir.path(), &extra_url)?;
    login_rt.env = EnvSource::default();
    login_rt.stdin_is_tty = true;
    login_rt.stdout_is_tty = true;
    login_rt.prompter = SharedPrompter(ScriptedPrompter::new(&[
        extra_url.as_str(),
        "secret-key-1234",
    ]));
    let login = run_cli(
        &args(&["oneuptime", "login", "--context", "limited"]),
        &login_rt,
    )
    .await;
    assert_eq!(login.exit_code, CliExitCode::Success, "{}", login.stderr);
    assert!(
        login.stdout.contains("limited project read scope"),
        "stdout: {}",
        login.stdout
    );

    extra_rt.live_stdout = LiveStdout::streaming();
    extra_rt.follow_max_polls = Some(1);
    let follow_stream = run_cli(&args(&["oneuptime", "logs", "--follow"]), &extra_rt).await;
    assert_eq!(follow_stream.exit_code, CliExitCode::Success);
    assert!(follow_stream.stdout.is_empty());

    let bad_manifest = dir.path().join("missing-manifest.json");
    let dbt_err = run_cli(
        &args(&[
            "oneuptime",
            "dbt",
            "upload",
            "--manifest",
            bad_manifest.to_str().ok_or("utf8")?,
        ]),
        &extra_rt,
    )
    .await;
    assert_eq!(dbt_err.exit_code, CliExitCode::GeneralError);

    // Exercise kubernetes_doctor with injected SharedOpsRunner + to_terraform_type_snake_case edge
    struct StubOpsRunner;
    impl ou_ops::runner::Runner for StubOpsRunner {
        fn run(&self, _command: &ou_ops::runner::Command) -> ou_ops::runner::Finished {
            ou_ops::runner::Finished {
                status: Some(1),
                stdout: String::new(),
                stderr: "kubectl not connected\n".to_string(),
                error: None,
            }
        }
    }
    let mut k8s_rt = env_runtime(dir.path(), &extra_url)?;
    k8s_rt.ops_runner = Some(SharedOpsRunner(Arc::new(StubOpsRunner)));
    let (k8s_out, _k8s_code) = crate::doctor::kubernetes_doctor(
        &crate::doctor::InstallationOptions::default(),
        None,
        &k8s_rt,
    )
    .await;
    assert!(!k8s_out.is_empty());
    assert_eq!(
        crate::resources::to_terraform_type_snake_case("aAPIb"),
        "a_ap_ib"
    );

    // Exercise describe_writes / describe_flag / state_path_plural_name / is_at_or_past / LiveStdout::kept
    let upd_only = crate::resources::DescribedField {
        name: "assignee".to_string(),
        title: "Assignee".to_string(),
        field_type: "Object ID".to_string(),
        flag: Some("--assignee".to_string()),
        email_flag: Some("--assignee-email".to_string()),
        required: false,
        create: false,
        update: true,
        read: true,
        description: "Assignee".to_string(),
        related_resource: None,
    };
    assert_eq!(super::resources::describe_writes(&upd_only), "update");
    assert_eq!(
        super::resources::describe_flag(&upd_only),
        "--assignee or --assignee-email"
    );
    assert_eq!(
        super::resources::state_path_plural_name("/no-such-state"),
        "states"
    );
    assert!(!super::resources::is_at_or_past(
        &json!({}),
        &json!({ "order": 2 }),
        "isResolvedState"
    ));
    let (live_out, kept_lines) = LiveStdout::kept();
    live_out.print("line-one");
    assert_eq!(
        kept_lines.lock().map(|g| g.clone()).unwrap_or_default(),
        vec!["line-one".to_string()]
    );

    Ok(())
}
