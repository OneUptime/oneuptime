//! An MCP call routed through the Runner, framed as Node's
//! `McpProxyExecutor` frames it: the request and credential checks, a stdio
//! server from the allowlist, a Streamable HTTP server behind the egress
//! check, and the response envelope. Every expected value was recorded by
//! running Node's own code (McpProxyExecutor, McpRunnerProxy, McpClient,
//! McpSignIn, EgressGuard) against the same servers.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use axum::Router;
use ou_config::EnvSource;
use ou_http_kit::AllowlistEntry;
use ou_runbook::{
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A stdio scenario Node ran: its name, the envelope, success, exit code
/// and error Node gave, and the lines its client wrote to the server.
type StdioVector = (
    &'static str,
    &'static str,
    bool,
    Option<i32>,
    Option<&'static str>,
    &'static str,
);

/// A stdio MCP server, the one Node's executor was run against: it notes
/// the names in its environment, where its home is, and each line it
/// reads, then answers as its mode says.
const STUB_SERVER: &str = r#"#!/bin/bash
log="$1"
mode="$2"
names=$(env | cut -d= -f1 | grep -v -x -e _ -e PWD -e SHLVL -e OLDPWD | sort | tr '\n' ' ')
printf 'ENV %s\n' "$names" >> "$log"
case "$HOME" in
  "$TMPDIR"/oneuptime-mcp-stdio-??????) printf 'HOME %s\n' "$(stat -c %a "$HOME")" >> "$log" ;;
  *) printf 'HOME elsewhere\n' >> "$log" ;;
esac
[ -n "${A+x}" ] && printf 'A=%s\n' "$A" >> "$log"
init='{"jsonrpc":"2.0","id":"1","result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"stub","version":"0.1"},"capabilities":{"tools":{}},"zeta":1,"alpha":2}}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  case "$line" in
    *'"method":"initialize"'*)
      case "$mode" in
        nojson) printf 'not json\n' ;;
        noversion) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}' ;;
        rpcerror) printf '%s\n' '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"  boom  "}}' ;;
        exit) echo "  fatal: no config  " >&2; exit 3 ;;
        signal) kill -TERM $$ ;;
        rtsignal) kill -35 $$ ;;
        closeout) exec 1>&-; sleep 5 ;;
        silent) ;;
        large) printf '{"jsonrpc":"2.0","id":1,"result":{"pad":"%s"}}\n' "$(head -c 2000 /dev/zero | tr '\0' 'x')" ;;
        tail) printf '%s' "$init"; exit 0 ;;
        *) printf '\n%s\n' "$init" ;;
      esac ;;
    *'"method":"ping"'*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'
      printf '%s\n' '[{"jsonrpc":"2.0","id":7,"method":"ping"},{"jsonrpc":"2.0","id":null,"method":"x"},{"jsonrpc":"2.0","id":8,"method":"sampling/createMessage"},5,{"jsonrpc":"2.0","id":2,"result":{}}]' ;;
    *'"method":"tools/list"'*)
      if [ "$mode" = listnotools ]; then
        printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":"notanobject"}'
      else
        printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}}],"nextCursor":"c2"}}'
      fi ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"token %s"}],"isError":false}}\n' "$API_TOKEN" ;;
  esac
done
"#;

/// The request every vector starts from (Node's scratch `base`).
fn base() -> Value {
    json!({
        "version": 1,
        "requestId": "req-1",
        "serverId": "srv-1",
        "transportMode": "Stdio",
        "operation": "Initialize",
        "timeoutMs": 5000,
        "maxResponseBytes": 65536,
        "stdio": {"command": "/bin/true"},
    })
}

/// `base()` with `changes` made: a null removes the field, as `undefined`
/// does in Node's vectors.
fn with(changes: Value) -> Value {
    let mut payload = base();
    if let (Value::Object(payload), Value::Object(changes)) = (&mut payload, changes) {
        for (key, value) in changes {
            match value {
                Value::Null => payload.remove(&key),
                value => payload.insert(key, value),
            };
        }
    }
    payload
}

/// A PrivateHttp request (`stdio` removed).
fn http_with(changes: Value) -> Value {
    let mut payload = with(json!({"transportMode": "PrivateHttp", "stdio": null}));
    if let (Value::Object(payload), Value::Object(changes)) = (&mut payload, changes) {
        payload.extend(changes);
    }
    payload
}

fn stdio_with(stdio: Value) -> Value {
    with(json!({ "stdio": stdio }))
}

/// The timeout of a call whose server is to answer or exit, where Node's
/// vectors give 5000 ms: long enough for a loaded machine to start the
/// server. Only an answer that the call timed out depends on it.
const ANSWERING_TIMEOUT_MS: u64 = 30_000;

/// `stdio_with(stdio)` for a server that is to answer or exit.
fn answering(stdio: Value) -> Value {
    let mut payload = stdio_with(stdio);
    payload["timeoutMs"] = json!(ANSWERING_TIMEOUT_MS);
    payload
}

/// The requests Node refused, in the order of `NODE_REQUEST_REFUSALS`.
fn refused_requests() -> Vec<Value> {
    let many_env: serde_json::Map<String, Value> =
        (0..33).map(|i| (format!("K{i}"), json!("v"))).collect();
    let url = |url: &str| http_with(json!({ "http": { "url": url } }));
    vec![
        json!("nope"),
        with(json!({"version": 2})),
        with(json!({"version": "1"})),
        with(json!({"version": null})),
        with(json!({"version": [1, null, 2]})),
        with(json!({"requestId": "  "})),
        with(json!({"requestId": "x".repeat(129)})),
        with(json!({"serverId": 5})),
        with(json!({"transportMode": "Sse"})),
        with(json!({"operation": "Call"})),
        with(json!({"timeoutMs": 999})),
        with(json!({"timeoutMs": "5000"})),
        with(json!({"maxResponseBytes": 3_000_000})),
        with(json!({"http": {"url": "http://a"}})),
        with(json!({"transportMode": "PrivateHttp", "http": {"url": "http://a"}})),
        with(json!({"transportMode": "PrivateHttp", "stdio": null})),
        http_with(json!({"http": []})),
        url("  "),
        url(&format!("http://{}", "a".repeat(2050))),
        url("http://a\tb"),
        url("not a url"),
        url("ftp://a/"),
        url("http://u:p@a/"),
        url("http://169.254.169.254/"),
        url("http://Metadata.Google.Internal./x"),
        url("http://[fd00:ec2::254]/"),
        url("http://x.metadata.azure.internal/"),
        with(json!({"stdio": "x"})),
        stdio_with(json!({"command": 5})),
        stdio_with(json!({"command": "  "})),
        stdio_with(json!({"command": "a".repeat(513)})),
        stdio_with(json!({"command": "a\u{1}b"})),
        stdio_with(json!({"command": "a;b"})),
        stdio_with(json!({"command": "-x"})),
        stdio_with(json!({"command": "bin/x"})),
        stdio_with(json!({"command": "/bin/../x"})),
        stdio_with(json!({"command": "/bin/"})),
        stdio_with(json!({"command": "/bin/x", "args": "a"})),
        stdio_with(json!({"command": "/bin/x", "args": vec!["a"; 65]})),
        stdio_with(json!({"command": "/bin/x", "args": [1]})),
        stdio_with(json!({"command": "/bin/x", "args": ["a".repeat(4097)]})),
        stdio_with(json!({"command": "/bin/x", "args": ["a\u{0}"]})),
        stdio_with(json!({"command": "/bin/x", "workingDirectory": 5})),
        stdio_with(
            json!({"command": "/bin/x", "workingDirectory": format!("/{}", "a".repeat(1024))}),
        ),
        stdio_with(json!({"command": "/bin/x", "workingDirectory": "/a\u{7}"})),
        stdio_with(json!({"command": "/bin/x", "workingDirectory": "  "})),
        stdio_with(json!({"command": "/bin/x", "workingDirectory": "/a/../b"})),
        stdio_with(json!({"command": "/bin/x", "env": []})),
        stdio_with(json!({"command": "/bin/x", "env": many_env})),
        stdio_with(json!({"command": "/bin/x", "env": {"1BAD": "v"}})),
        stdio_with(json!({"command": "/bin/x", "env": {"A".repeat(129): "v"}})),
        stdio_with(json!({"command": "/bin/x", "env": {"ld_preload": "v"}})),
        stdio_with(json!({"command": "/bin/x", "env": {"ONEUPTIME_RUNNER_KEY": "v"}})),
        stdio_with(json!({"command": "/bin/x", "env": {"A": 5}})),
        stdio_with(json!({"command": "/bin/x", "env": {"A": "a".repeat(4097)}})),
        stdio_with(json!({"command": "/bin/x", "env": {"A": "a\u{0}"}})),
        with(json!({"params": []})),
        with(json!({"operation": "CallTool"})),
        with(json!({"operation": "CallTool", "params": {"name": "  "}})),
        with(json!({"operation": "CallTool", "params": {"name": "t", "arguments": []}})),
        with(json!({"clientInfo": {"name": "n"}})),
        {
            let mut payload = base();
            payload["clientInfo"] = Value::Null;
            payload
        },
    ]
}

/// The credentials Node refused, in the order of `NODE_CREDENTIAL_REFUSALS`.
fn refused_credentials() -> Vec<Value> {
    let headers = |headers: Value| json!({"credentialType": "McpProxyHeaders", "headers": headers});
    let oauth = |oauth: Value| json!({"credentialType": "McpProxyHeaders", "oauth": oauth});
    vec![
        json!("x"),
        json!({"credentialType": "Other"}),
        headers(json!([])),
        headers(json!({"Bad Name": "v"})),
        headers(json!({"user-agent": "v"})),
        headers(json!({"X-A": "a\u{1}"})),
        headers(json!({ "X".repeat(101): "v" })),
        oauth(json!("x")),
        oauth(json!({"tokenUrl": "ftp://x"})),
        oauth(json!({"tokenUrl": "https://t/token", "clientId": " id ", "clientSecret": "  "})),
    ]
}

/// The Runner's own environment in every vector.
fn runner_environment(tmp: &Path) -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_default(),
        ),
        ("LANG".to_string(), "C.UTF-8".to_string()),
        ("TMPDIR".to_string(), tmp.display().to_string()),
        (
            "ONEUPTIME_SECRET".to_string(),
            "runner-own-secret-value".to_string(),
        ),
        // Too short to be redacted, as Node leaves it.
        ("ONEUPTIME_INGESTION_KEY".to_string(), "short1".to_string()),
        ("UNRELATED".to_string(), "x".to_string()),
    ])
}

/// A Runner whose temporary directory is `tmp`, whose stdio allowlist is
/// `allowlist`, and whose MCP requests may reach this machine.
fn runner(
    tmp: &Path,
    allowlist: &[String],
) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let mut config = RunnerConfig::from_env(&EnvSource::new())?;
    config.temp_dir = tmp.to_path_buf();
    config.mcp_stdio_allowlist = allowlist.to_vec();
    let mut executor = RunnerStepExecutor::new(config, "runner-key-for-mcp-tests");
    executor.base_env_override = Some(runner_environment(tmp));
    executor.mcp_egress_allowlist = ["127.0.0.1", "::1"]
        .into_iter()
        .filter_map(AllowlistEntry::parse)
        .collect();
    Ok(executor)
}

fn job(payload: Value, credential: Option<Value>) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::McpProxy,
        script: String::new(),
        payload,
        credential,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 60_000,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

/// A result as Node's was recorded: its envelope's `durationMs` as 0.
fn recorded(result: &RunnerJobResult) -> (String, bool, Option<i32>, Option<String>) {
    let at = result.output.find("\"durationMs\":").map(|at| at + 13);
    let output = match at {
        Some(at) => {
            let digits = result.output[at..]
                .chars()
                .take_while(char::is_ascii_digit)
                .count();
            format!("{}0{}", &result.output[..at], &result.output[at + digits..])
        }
        None => result.output.clone(),
    };
    (
        output,
        result.success,
        result.exit_code,
        result.error_message.clone(),
    )
}

#[tokio::test]
async fn a_request_node_refuses_is_refused_in_nodes_words() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let payloads = refused_requests();
    assert_eq!(payloads.len(), NODE_REQUEST_REFUSALS.len());
    for (payload, expected) in payloads.into_iter().zip(NODE_REQUEST_REFUSALS) {
        let result = executor.execute(&job(payload.clone(), None)).await;
        assert_eq!(
            result.error_message.as_deref(),
            Some(*expected),
            "{payload}"
        );
    }
    // The envelope of a request that could not be read names it as well as
    // it can.
    let unread = with(json!({"requestId": " r2 ", "operation": "Ping", "version": 3}));
    let result = executor.execute(&job(unread, None)).await;
    assert_eq!(recorded(&result).0, NODE_INVALID_ENVELOPE);
    Ok(())
}

#[tokio::test]
async fn a_credential_node_refuses_is_refused_in_nodes_words() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let credentials = refused_credentials();
    assert_eq!(credentials.len(), NODE_CREDENTIAL_REFUSALS.len());
    for (credential, expected) in credentials.into_iter().zip(NODE_CREDENTIAL_REFUSALS) {
        let result = executor
            .execute(&job(base(), Some(credential.clone())))
            .await;
        assert_eq!(
            result.error_message.as_deref(),
            Some(*expected),
            "{credential}"
        );
    }
    let refused = executor
        .execute(&job(
            with(json!({"operation": "ListTools"})),
            Some(json!({"credentialType": "nope"})),
        ))
        .await;
    assert_eq!(recorded(&refused).0, NODE_CREDENTIAL_ENVELOPE);
    // A credential Node takes goes on to the server: here, a Runner that
    // runs no stdio server.
    for credential in [
        json!(null),
        json!({"credentialType": "McpProxyHeaders", "headers": {"X-Key": " v1 ", "Skip": 5, " ": "x", "Empty": "  "}}),
        json!({"credentialType": "McpProxyHeaders", "oauth": {"tokenUrl": " https://t/token ", "clientId": " id ", "clientSecret": " sec ", "scope": " s ", "audience": "  "}}),
    ] {
        let result = executor.execute(&job(base(), Some(credential))).await;
        assert_eq!(recorded(&result).0, NODE_STDIO_DISABLED);
    }
    Ok(())
}

#[test]
fn the_stdio_allowlist_is_read_as_node_reads_it() -> TestResult {
    let mut env = EnvSource::new();
    env.set(
        "ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST",
        "npx, /usr/bin/node;uvx\n/opt/x;; npx ,bad cmd,-x,rel/x,/a/../b",
    );
    let config = RunnerConfig::from_env(&env)?;
    assert_eq!(
        config.mcp_stdio_allowlist,
        ["npx", "/usr/bin/node", "uvx", "/opt/x"]
    );
    env.set("ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST", "  ");
    assert!(RunnerConfig::from_env(&env)?.mcp_stdio_allowlist.is_empty());
    Ok(())
}

/// The stdio scenarios Node was run with: each one's request, its
/// arguments to the stub server after the log path. All but the two that
/// time out are given `ANSWERING_TIMEOUT_MS`.
fn stdio_scenario(name: &str, stub: &str, tmp: &Path) -> Value {
    let stdio = |args: &[&str], env: Value| {
        let log = tmp.join(format!("{name}.log")).display().to_string();
        let mut args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        args.insert(0, log);
        json!({"command": stub, "args": args, "env": env})
    };
    let none = json!({});
    let mut request = match name {
        "initialize" => {
            json!({"stdio": stdio(&["initialize"], json!({"API_TOKEN": "tok-abcdef", "SHORT": "abc"}))})
        }
        "ping" => {
            json!({"operation": "Ping", "stdio": stdio(&["ping"], none), "clientInfo": {"name": "", "version": "", "title": "T"}})
        }
        "list" => {
            json!({"operation": "ListTools", "stdio": stdio(&["list"], none), "params": {"cursor": " c1 "}})
        }
        "call" => {
            json!({"operation": "CallTool", "stdio": stdio(&["call"], json!({"API_TOKEN": "tok-abcdef"})), "params": {"name": " echo ", "arguments": {"a": "x", "b": 1}}})
        }
        "silent" => json!({"timeoutMs": 5000, "stdio": stdio(&["silent"], none)}),
        "large" => json!({"maxResponseBytes": 1024, "stdio": stdio(&["large"], none)}),
        "listnotools" => json!({"operation": "ListTools", "stdio": stdio(&["listnotools"], none)}),
        "notallowed" => json!({"stdio": {"command": "/bin/cat"}}),
        "notfound" => json!({"stdio": {"command": "/nonexistent/mcp-server"}}),
        "notexecutable" => json!({"stdio": {"command": tmp.join("not-executable")}}),
        "closeout" => json!({"timeoutMs": 5000, "stdio": stdio(&["closeout"], none)}),
        "envdup" => json!({"stdio": stdio(&["initialize"], json!({"A": "1", "A ": "2"}))}),
        "notdir" => json!({"stdio": {"command": "/etc/passwd/x"}}),
        mode => json!({"stdio": stdio(&[mode], none)}),
    };
    if let Value::Object(request) = &mut request {
        request
            .entry("timeoutMs")
            .or_insert(json!(ANSWERING_TIMEOUT_MS));
    }
    let mut payload = with(request);
    payload["requestId"] = json!(format!("req-{name}"));
    payload
}

/// The lines a stub server logged as read: all but its environment's.
fn lines_read(log: &str) -> String {
    log.lines()
        .filter(|line| !line.starts_with("ENV ") && !line.starts_with("HOME "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The log at `path` once a stub server has logged reading `lines` (or 20 s
/// have passed: a loaded machine can run it late), and 300 ms more for any
/// line it reads after them.
async fn server_log(path: &Path, lines: &str) -> String {
    let log = || std::fs::read_to_string(path).unwrap_or_default();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while lines_read(&log()) != lines && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    log()
}

#[tokio::test]
async fn a_stdio_server_is_spoken_to_and_answered_for_as_node_does() -> TestResult {
    let tmp = TempDir::new()?;
    let stub = tmp.path().join("stub-mcp.sh");
    std::fs::write(&stub, STUB_SERVER)?;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))?;
    std::fs::write(tmp.path().join("not-executable"), "#!/bin/bash\n")?;
    let stub = stub.display().to_string();
    let allowlist = [
        stub.clone(),
        "/nonexistent/mcp-server".to_string(),
        tmp.path().join("not-executable").display().to_string(),
        "/etc/passwd/x".to_string(),
    ];
    let executor = runner(tmp.path(), &allowlist)?;
    let shown_tmp = tmp.path().display().to_string();
    for (name, output, success, exit_code, error, lines) in NODE_STDIO.iter().chain(NODE_STDIO_MORE)
    {
        let payload = stdio_scenario(name, &stub, tmp.path());
        let result = executor.execute(&job(payload, None)).await;
        let expected = (
            output.replace("{tmp}", &shown_tmp),
            *success,
            *exit_code,
            error.map(|error| error.replace("{tmp}", &shown_tmp)),
        );
        assert_eq!(recorded(&result), expected, "{name}");
        // What the server read, once it has read all it will.
        let lines = lines.trim_end_matches('\n');
        let log = server_log(&tmp.path().join(format!("{name}.log")), lines).await;
        assert_eq!(lines_read(&log), lines, "{name}");
        if !log.is_empty() {
            // Only the safe variables, a private home of its own, and what
            // the request sets.
            let names = log
                .lines()
                .find(|line| line.starts_with("ENV "))
                .unwrap_or_default();
            let expected = match *name {
                "initialize" => "ENV API_TOKEN HOME LANG PATH SHORT TMPDIR ",
                "call" => "ENV API_TOKEN HOME LANG PATH TMPDIR ",
                "envdup" => "ENV A HOME LANG PATH TMPDIR ",
                _ => "ENV HOME LANG PATH TMPDIR ",
            };
            assert_eq!(names, expected, "{name}");
            assert!(log.contains("\nHOME 700\n"), "{name}: {log}");
        }
    }
    // Each private home is gone with its call.
    let homes = std::fs::read_dir(tmp.path())?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("oneuptime-mcp-stdio-")
        })
        .count();
    assert_eq!(homes, 0);
    Ok(())
}

#[tokio::test]
async fn a_stdio_server_that_cannot_start_or_dies_of_a_signal_without_a_name_is_described(
) -> TestResult {
    let tmp = TempDir::new()?;
    let stub = tmp.path().join("stub-mcp.sh");
    std::fs::write(&stub, STUB_SERVER)?;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))?;
    let stub = stub.display().to_string();
    let executor = runner(tmp.path(), &[stub.clone(), "/etc/passwd/x".to_string()])?;
    // Node's `spawn` throws `spawn ENOTDIR` (its executor reports the
    // error's message; Node's own vector reads "Error: spawn ENOTDIR" only
    // because jest runs it in a realm of its own).
    let result = executor
        .execute(&job(stdio_scenario("notdir", &stub, tmp.path()), None))
        .await;
    assert_eq!(
        recorded(&result).0,
        r#"{"version":1,"requestId":"req-notdir","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"Other","message":"spawn ENOTDIR"},"durationMs":0}"#
    );
    // A signal Node has no name for: Node says "exit code 0", which it was
    // not; the Runner names the signal by its number.
    let result = executor
        .execute(&job(stdio_scenario("rtsignal", &stub, tmp.path()), None))
        .await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("The stdio MCP server exited before answering (signal 35).")
    );
    // A job that runs no longer than the call asks for, at most.
    let mut unbounded = job(stdio_scenario("silent", &stub, tmp.path()), None);
    unbounded.payload["timeoutMs"] = json!(1000);
    unbounded.timeout_in_ms = 0;
    let result = executor.execute(&unbounded).await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("Stdio MCP server did not answer within 1000 ms.")
    );
    // A proxy job that came without its request.
    let result = executor.execute(&job(Value::Null, None)).await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("MCP proxy job arrived without its request payload.")
    );
    Ok(())
}

#[tokio::test]
async fn a_stdio_server_is_stopped_once_it_answered_and_kept_from_outliving_the_call() -> TestResult
{
    let tmp = TempDir::new()?;
    // A server that answers, then ignores SIGTERM and its stdin closing,
    // and notes when it is gone.
    let stubborn = tmp.path().join("stubborn.sh");
    std::fs::write(
        &stubborn,
        r#"#!/bin/bash
trap '' TERM
echo $$ > "$1"
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"x"}}'
while true; do sleep 0.05; done
"#,
    )?;
    std::fs::set_permissions(&stubborn, std::fs::Permissions::from_mode(0o755))?;
    let stubborn = stubborn.display().to_string();
    let executor = runner(tmp.path(), std::slice::from_ref(&stubborn))?;
    let pid_file = tmp.path().join("pid");
    let payload = answering(json!({"command": stubborn, "args": [pid_file]}));
    let result = executor.execute(&job(payload, None)).await;
    assert!(result.success, "{result:?}");
    // SIGTERM is ignored; the SIGKILL that follows it is not.
    assert!(gone(&pid_file).await?, "the server outlived its call");
    // A server that fails the call, and ignores SIGTERM, is stopped too.
    let failing = tmp.path().join("failing.sh");
    std::fs::write(
        &failing,
        r#"#!/bin/bash
trap '' TERM
echo $$ > "$1"
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"error":{"message":" "}}'
while true; do sleep 0.05; done
"#,
    )?;
    std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755))?;
    let failing = failing.display().to_string();
    let executor = runner(tmp.path(), std::slice::from_ref(&failing))?;
    let payload = answering(json!({"command": failing, "args": [pid_file]}));
    let result = executor.execute(&job(payload, None)).await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("The stdio MCP server answered with an error: Unknown error")
    );
    assert!(
        gone(&pid_file).await?,
        "the failing server outlived its call"
    );
    Ok(())
}

#[tokio::test]
async fn a_stdio_server_is_killed_via_rustix_even_when_path_has_no_bash() -> TestResult {
    let tmp = TempDir::new()?;
    let empty_bin = tmp.path().join("empty-bin");
    std::fs::create_dir_all(&empty_bin)?;
    let stubborn = tmp.path().join("stubborn_sh.sh");
    std::fs::write(
        &stubborn,
        r#"#!/bin/sh
trap '' TERM
echo $$ > "$1"
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"x"}}'
while true; do /bin/sleep 0.05; done
"#,
    )?;
    std::fs::set_permissions(&stubborn, std::fs::Permissions::from_mode(0o755))?;
    let stubborn = stubborn.display().to_string();
    let mut executor = runner(tmp.path(), std::slice::from_ref(&stubborn))?;
    if let Some(env) = executor.base_env_override.as_mut() {
        env.insert("PATH".to_string(), empty_bin.display().to_string());
    }
    let pid_file = tmp.path().join("pid");
    let payload = answering(json!({"command": stubborn, "args": [pid_file]}));
    let result = executor.execute(&job(payload, None)).await;
    assert!(result.success, "{result:?}");
    // Child is already reaped before execute() returns, with zero bash spawns.
    assert!(
        gone(&pid_file).await?,
        "stubborn stdio server outlived its call without bash on PATH"
    );
    Ok(())
}

/// Whether the process whose pid `pid_file` holds is gone, or left for its
/// parent to reap, within 20 s: a loaded machine can be slow to start the
/// `kill` that the Runner stops a server with.
async fn gone(pid_file: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let stat = format!("/proc/{}/stat", std::fs::read_to_string(pid_file)?.trim());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let now = std::fs::read_to_string(&stat).unwrap_or_default();
        if now.is_empty() || now.contains(") Z ") {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_stdio_server_runs_where_the_request_says_and_a_home_that_cannot_be_made_fails_the_call(
) -> TestResult {
    let tmp = TempDir::new()?;
    let pwd = tmp.path().join("pwd.sh");
    std::fs::write(
        &pwd,
        "#!/bin/bash\nread -r line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"%s\",\"deep\":%s1%s}}\\n' \"$PWD\" \"$(printf '[%.0s' $(seq 1 $2))\" \"$(printf ']%.0s' $(seq 1 $2))\"\n",
    )?;
    std::fs::set_permissions(&pwd, std::fs::Permissions::from_mode(0o755))?;
    let pwd = pwd.display().to_string();
    let executor = runner(tmp.path(), std::slice::from_ref(&pwd))?;
    let result = executor
        .execute(&job(
            answering(json!({"command": pwd, "args": ["x", "2"], "workingDirectory": " /usr "})),
            None,
        ))
        .await;
    assert!(
        result
            .output
            .contains(r#""result":{"protocolVersion":"/usr","deep":[[1]]}"#),
        "{result:?}"
    );
    // An answer nested deeper than the Runner reads is refused, not cut.
    let result = executor
        .execute(&job(
            answering(json!({"command": pwd, "args": ["x", "1200"]})),
            None,
        ))
        .await;
    assert_eq!(
        result.error_message.as_deref(),
        Some(
            "The MCP server's answer nests more than 1000 levels deep, more than OneUptime reads."
        )
    );
    // The private home is made in the Runner's temporary directory.
    let missing = tmp.path().join("missing");
    let mut executor = runner(&missing, std::slice::from_ref(&pwd))?;
    executor.config.temp_dir = missing;
    let result = executor
        .execute(&job(stdio_with(json!({"command": pwd})), None))
        .await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("No such file or directory (os error 2)")
    );
    Ok(())
}

/// An answer as deep as one is read is looked through for secrets and passed on by the Runner's
/// own threads, whose stack has room for it.
#[test]
fn an_answer_as_deep_as_one_is_read_is_passed_on() -> TestResult {
    for (open, close) in [("[", "]"), (r#"{"a":"#, "}")] {
        let output = ou_testkit::block_on_a_server_thread(move || async move {
            let tmp = TempDir::new()?;
            let (server, answer) = (tmp.path().join("server.sh"), tmp.path().join("answer"));
            std::fs::write(&server, "#!/bin/sh\nread -r line\ncat \"$1\"\n")?;
            std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755))?;
            // The message, its result and what is innermost are three levels more.
            let deep = format!("{}7{}", open.repeat(996), close.repeat(996));
            let message = format!(
                r#"{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":"1","deep":{deep}}}}}"#
            );
            std::fs::write(&answer, format!("{message}\n"))?;
            let server = server.display().to_string();
            let executor = runner(tmp.path(), std::slice::from_ref(&server))
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            let payload = answering(json!({"command": server, "args": [answer]}));
            Ok::<_, std::io::Error>(executor.execute(&job(payload, None)).await)
        })??;
        assert_eq!(output.error_message, None);
        assert!(
            output.output.contains(&open.repeat(996)),
            "{}",
            output.output
        );
    }
    Ok(())
}

/// What the stub HTTP server heard, one string per request as `NODE_HTTP`
/// records them, and how many sessions it started.
#[derive(Default)]
struct Seen {
    requests: Mutex<Vec<String>>,
    sessions: AtomicUsize,
}

type Heard = Arc<Seen>;

/// The headers a recorded request shows, in this order.
const RECORDED_HEADERS: &[&str] = &[
    "content-type",
    "accept",
    "user-agent",
    "authorization",
    "mcp-protocol-version",
    "mcp-session-id",
    "x-key",
];

/// The initialize answer Node's scratch server gave.
const INIT_ANSWER: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":" stub ","title":"","version":"0.1"},"capabilities":{"tools":{"listChanged":true}},"instructions":" use it "}}"#;

fn answer(status: u16, headers: &[(&str, &str)], body: impl Into<Body>) -> Response {
    let mut response = Response::new(body.into());
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            response.headers_mut().append(name, value);
        }
    }
    response
}

fn json_answer(status: u16, body: &str) -> Response {
    answer(
        status,
        &[("content-type", "application/json")],
        body.to_string(),
    )
}

/// A body sent in pieces, `pause` apart, ending `pause` after the last.
fn streamed(pieces: Vec<&'static str>, pause: Duration) -> Body {
    let stream = futures::stream::unfold(
        (pieces.into_iter(), false),
        move |(mut pieces, waited)| async move {
            if waited {
                tokio::time::sleep(pause).await;
            }
            let piece = pieces.next()?;
            Some((
                Ok::<_, std::io::Error>(bytes::Bytes::from(piece)),
                (pieces, true),
            ))
        },
    );
    Body::from_stream(stream)
}

/// One request to the stub server, as its scenarios tell requests apart.
struct Asked {
    /// The HTTP method.
    http_method: String,
    path: String,
    /// The JSON-RPC method, `reply:<id>` for a reply, the HTTP method for
    /// a request with no body, or `bad`.
    method: String,
    authorized: bool,
    session: Option<String>,
    /// The JSON-RPC id.
    id: Value,
}

/// How scenario `name` of Node's scratch server answers `asked`.
async fn scenario_answer(name: &str, asked: &Asked, seen: &Seen) -> Response {
    let empty = || answer(202, &[], Body::empty());
    fn session(id: &str) -> [(&str, &str); 2] {
        [("content-type", "application/json"), ("mcp-session-id", id)]
    }
    match (name, asked.method.as_str()) {
        ("initialize", "initialize") => answer(200, &[("content-type", "application/json"), ("mcp-session-id", " sess-1 ")], INIT_ANSWER),
        ("list", "initialize") => answer(200, &session("sess-2"), INIT_ANSWER),
        ("list", "tools/list") => answer(
            200,
            &[("content-type", "text/event-stream")],
            streamed(
                vec![
                    ": keep-alive\n\nevent: other\ndata: {}\n\n",
                    "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/x\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\r\n\r",
                    "\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"b\",\"z\":1,\"a\":2},\"skip\",{\"name\":\"tok-http-123\"}],\ndata: \"nextCursor\":\" n2 \"}}\n\n",
                ],
                Duration::from_millis(100),
            ),
        ),
        ("call" | "rpcError" | "wrongType" | "envelopeTooLarge" | "oauth" | "noIdMessage" | "listPlain" | "callEcho" | "pingSlow" | "callNotFound" | "rpcBare", "initialize") => json_answer(200, INIT_ANSWER),
        ("call", "tools/call") => json_answer(200, r#"[{"jsonrpc":"2.0","method":"note"},{"jsonrpc":"2.0","id":"2","result":{"content":[{"type":"text","text":"key-value-1 and runner-own-secret-value"}],"isError":false}}]"#),
        ("ping", "initialize") => json_answer(200, r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":[]}}"#),
        ("ping", "ping") => json_answer(200, r#"{"jsonrpc":"2.0","id":2,"result":{"ignored":true}}"#),
        ("listNoTools", "initialize") => json_answer(200, r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"prompts":{}}}}"#),
        ("signInRefused", "initialize") => answer(401, &[("content-type", "application/json"), ("www-authenticate", "Bearer resource_metadata=\"x\"")], r#"{"error":{"message":"bad token tok-http-123"}}"#),
        ("serverError", "initialize") => json_answer(503, &format!("  upstream {}  ", "x".repeat(400))),
        ("notMcp", _) => answer(404, &[("content-type", "text/html")], "<h1>nope</h1>"),
        ("legacySse", _) if asked.http_method == "POST" => answer(405, &[], Body::empty()),
        ("legacySse", _) => answer(200, &[("content-type", "text/event-stream")], streamed(vec!["event: endpoint\ndata: /messages\n\n"], Duration::from_millis(100))),
        ("sessionEnded", "DELETE") => answer(200, &[], Body::empty()),
        ("sessionEnded", "initialize") => answer(200, &session("s161"), INIT_ANSWER),
        ("sessionEnded", "tools/call") => answer(404, &[], Body::empty()),
        ("rpcError", "tools/call") => json_answer(200, r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32602.5,"message":" bad key-value-1 "}}"#),
        ("wrongType", "tools/call") => answer(200, &[("content-type", "Text/Plain; key-value-1")], "hi"),
        ("wrongTypeInit", _) => answer(200, &[], "hi"),
        ("redirect", _) => answer(307, &[("location", "/other")], Body::empty()),
        ("tooLarge", "initialize") => json_answer(200, &json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "x".repeat(3000)}}).to_string()),
        ("envelopeTooLarge", "tools/call") => json_answer(200, &json!({"jsonrpc": "2.0", "id": 2, "result": {"text": "y".repeat(900)}}).to_string()),
        ("noAnswer", "initialize") => json_answer(200, r#"{"jsonrpc":"2.0","id":5,"result":{}}"#),
        ("notJson", "initialize") => json_answer(200, "{oops"),
        ("streamEnds", "initialize") => answer(200, &[("content-type", "text/event-stream")], "data: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{}}\n\n"),
        ("slow", "initialize") => {
            tokio::time::sleep(Duration::from_millis(3000)).await;
            answer(200, &[], Body::empty())
        }
        ("oauth", _) if asked.path == "/token" && asked.authorized => json_answer(401, r#"{"error":"invalid_client"}"#),
        ("oauth", _) if asked.path == "/token" => json_answer(200, r#"{"access_token":" at-123456 ","expires_in":"3600"}"#),
        ("oauth", "tools/call") => json_answer(200, r#"{"jsonrpc":"2.0","id":2,"result":{"echo":"at-123456 s3cret-value"}}"#),
        ("oauthRefused", _) => json_answer(400, r#"{"error":"invalid_scope"}"#),
        ("oauthNoToken", _) => json_answer(200, r#"{"token_type":"bearer"}"#),
        ("oauthBothRefused", _) => json_answer(401, ""),
        ("bareInit", "initialize") => json_answer(200, r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"prompts":{}},"serverInfo":{"name":"s"}}}"#),
        ("noIdMessage", "tools/call") => json_answer(200, r#"[{"jsonrpc":"2.0","result":{}},{"jsonrpc":"2.0","id":2,"result":5}]"#),
        ("listPlain", "tools/list") => json_answer(200, r#"{"jsonrpc":"2.0","id":2,"result":{"tools":"none"}}"#),
        ("callEcho", "tools/call") => json_answer(200, r#"{"jsonrpc":"2.0","id":2,"result":{"text":"short1 and runner-own-secret-value","flag":true,"off":false,"none":null,"big":1e400,"esc":"q\"b\\s\bt\tn\nf\fr\r\u0001"}}"#),
        ("initializedRefused" | "initializedFails" | "callForbidden", "initialize") => answer(200, &session("sess-9"), INIT_ANSWER),
        ("initializedRefused", "notifications/initialized") => answer(401, &[], Body::empty()),
        ("initializedFails", "notifications/initialized") => answer(500, &[], Body::empty()),
        ("probeRefused", _) if asked.http_method == "POST" => answer(404, &[], Body::empty()),
        ("probeRefused", _) => json_answer(401, r#"{"error":{"message":"who?"}}"#),
        ("probePlain", _) if asked.http_method == "POST" => answer(400, &[], Body::empty()),
        ("probePlain", _) => answer(404, &[], Body::empty()),
        ("sessionRestarted" | "sessionRestartFails", "DELETE") => answer(200, &[], Body::empty()),
        ("sessionRestarted" | "sessionRestartFails", "initialize") => {
            let number = seen.sessions.fetch_add(1, Ordering::SeqCst) + 1;
            let body = json!({"jsonrpc": "2.0", "id": asked.id, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}});
            answer(200, &session(&format!("s-{number}")), body.to_string())
        }
        ("sessionRestarted" | "sessionRestartFails", "tools/call") if asked.session.as_deref() == Some("s-1") => answer(404, &[], Body::empty()),
        ("sessionRestarted", "tools/call") => json_answer(200, r#"{"jsonrpc":"2.0","id":4,"result":{"ok":true}}"#),
        ("sessionRestartFails", "tools/call") => json_answer(500, r#"{"error":{"message":"down"}}"#),
        ("pingSlow", "ping") => {
            tokio::time::sleep(Duration::from_millis(3000)).await;
            answer(200, &[], Body::empty())
        }
        ("callForbidden", "tools/call") => answer(403, &[("content-type", "text/plain")], "no"),
        ("callNotFound", "tools/call") => answer(404, &[], Body::empty()),
        ("sseRequests", "initialize") => answer(
            200,
            &[("content-type", "text/event-stream"), ("mcp-session-id", "sess-5")],
            streamed(
                vec![
                    "data: {\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"ping\"}\n\n",
                    "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{\"tools\":{}}}}\n\n",
                ],
                Duration::from_millis(200),
            ),
        ),
        ("sseRequests", "tools/call") => answer(
            200,
            &[("content-type", "text/event-stream")],
            streamed(
                vec![
                    "data: {\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"roots/list\"}\r\r",
                    "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"done\":true}}\r\r",
                ],
                Duration::from_millis(200),
            ),
        ),
        ("rpcBare", "tools/call") => json_answer(200, r#"{"jsonrpc":"2.0","id":2,"error":{}}"#),
        ("noVersion", "initialize") => json_answer(200, r#"{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}"#),
        _ => empty(),
    }
}

/// Serves scenario `name` of Node's scratch server on 127.0.0.1; its port
/// and what it heard.
async fn stub_http_server(name: &'static str) -> Result<(u16, Heard), Box<dyn std::error::Error>> {
    let heard: Heard = Arc::default();
    let app = Router::new()
        .fallback(
            move |State(heard): State<Heard>, request: Request| async move {
                let (parts, body) = request.into_parts();
                let body = axum::body::to_bytes(body, 1 << 20)
                    .await
                    .unwrap_or_default();
                let body = String::from_utf8_lossy(&body).into_owned();
                let header = |name: &str| -> Option<String> {
                    let values: Vec<&str> = parts
                        .headers
                        .get_all(name)
                        .iter()
                        .filter_map(|value| value.to_str().ok())
                        .collect();
                    (!values.is_empty()).then(|| values.join(", "))
                };
                let headers: String = RECORDED_HEADERS
                    .iter()
                    .filter_map(|name| header(name).map(|value| format!("{name}: {value}\n")))
                    .collect();
                let path = parts.uri.path().to_string();
                heard
                    .requests
                    .lock()
                    .push(format!("{} {path}\n{headers}\n{body}", parts.method));
                let message = serde_json::from_str::<Value>(&body).ok();
                let method = match &message {
                    Some(message) => match message.get("method").and_then(Value::as_str) {
                        Some(method) => method.to_string(),
                        None => format!(
                            "reply:{}",
                            message.get("id").cloned().unwrap_or(Value::Null)
                        ),
                    },
                    None if body.is_empty() => parts.method.to_string(),
                    None => "bad".to_string(),
                };
                let asked = Asked {
                    http_method: parts.method.to_string(),
                    path,
                    method,
                    authorized: parts.headers.contains_key("authorization"),
                    session: header("mcp-session-id"),
                    id: message
                        .and_then(|message| message.get("id").cloned())
                        .unwrap_or(Value::Null),
                };
                scenario_answer(name, &asked, &heard).await
            },
        )
        .with_state(heard.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((port, heard))
}

/// The request and credential scenario `name` was run with.
fn http_scenario(name: &str, port: u16) -> (Value, Option<Value>) {
    let credential = json!({"credentialType": "McpProxyHeaders", "headers": {"Authorization": "Bearer tok-http-123", "X-Key": "key-value-1"}});
    let oauth = |path: &str, client_id: &str, secret: &str, extra: Value| {
        let mut oauth = json!({"tokenUrl": format!("http://127.0.0.1:{port}{path}"), "clientId": client_id, "clientSecret": secret});
        if let (Value::Object(oauth), Value::Object(extra)) = (&mut oauth, extra) {
            oauth.extend(extra);
        }
        oauth
    };
    let (request, credential) = match name {
        "initialize" => (
            json!({"clientInfo": {"name": "n", "version": "v", "title": "T"}, "userAgent": " UA/2 "}),
            Some(credential),
        ),
        "list" => (
            json!({"operation": "ListTools", "params": {"cursor": " c9 "}}),
            Some(credential),
        ),
        "call" => (
            json!({"operation": "CallTool", "params": {"name": " echo ", "arguments": {"a": 1}}}),
            Some(credential),
        ),
        "ping" => (json!({"operation": "Ping"}), Some(credential)),
        "listNoTools" => (json!({"operation": "ListTools"}), Some(credential)),
        "legacySse" | "slow" => (json!({"timeoutMs": 1000}), Some(credential)),
        "sessionEnded" | "rpcError" | "wrongType" => (
            json!({"operation": "CallTool", "params": {"name": "t"}}),
            Some(credential),
        ),
        "tooLarge" => (json!({"maxResponseBytes": 1024}), Some(credential)),
        "envelopeTooLarge" => (
            json!({"operation": "CallTool", "maxResponseBytes": 1024, "params": {"name": "t"}}),
            Some(credential),
        ),
        "oauth" => (
            json!({"operation": "CallTool", "params": {"name": "t"}}),
            Some(
                json!({"credentialType": "McpProxyHeaders", "headers": {"Authorization": "Bearer old"}, "oauth": oauth("/token", "id:1 é", "s3cret-value", json!({"scope": "a b"}))}),
            ),
        ),
        "oauthRefused" => (
            json!({}),
            Some(
                json!({"credentialType": "McpProxyHeaders", "oauth": oauth("/token2", "id", "secret-2", json!({}))}),
            ),
        ),
        "oauthNoToken" => (
            json!({}),
            Some(
                json!({"credentialType": "McpProxyHeaders", "oauth": oauth("/token3", "id", "secret-3", json!({}))}),
            ),
        ),
        "oauthBothRefused" => (
            json!({}),
            Some(
                json!({"credentialType": "McpProxyHeaders", "oauth": oauth("/token4", "id", "secret-4", json!({}))}),
            ),
        ),
        "bareInit" => (
            json!({}),
            Some(
                json!({"credentialType": "McpProxyHeaders", "headers": {"X-Key": "key-value-0", "X-Key ": "key-value-1"}}),
            ),
        ),
        "noIdMessage"
        | "sessionRestarted"
        | "sessionRestartFails"
        | "callForbidden"
        | "callNotFound"
        | "sseRequests"
        | "rpcBare" => (
            json!({"operation": "CallTool", "params": {"name": "t"}}),
            Some(credential),
        ),
        "listPlain" => (json!({"operation": "ListTools"}), Some(credential)),
        "callEcho" => (
            json!({"operation": "CallTool", "params": {"name": "t", "arguments": {"a": 4, "10": 2, "b": 1, "2": 3}}}),
            Some(credential),
        ),
        "probeRefused" | "probePlain" => (json!({"timeoutMs": 2000}), Some(credential)),
        "pingSlow" => (
            json!({"operation": "Ping", "timeoutMs": 1000}),
            Some(credential),
        ),
        _ => (json!({}), Some(credential)),
    };
    let mut payload = http_with(
        json!({"http": {"url": format!("http://127.0.0.1:{port}/mcp"), "allowPrivateNetwork": true}}),
    );
    if let (Value::Object(payload), Value::Object(request)) = (&mut payload, request) {
        payload.extend(request);
    }
    (payload, credential)
}

#[tokio::test]
async fn a_streamable_http_server_is_spoken_to_and_answered_for_as_node_does() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let mut differences = Vec::new();
    for (name, output, error, requests) in NODE_HTTP.iter().chain(NODE_HTTP_MORE) {
        let (port, heard) = match *name {
            // Nothing listens on port 9 of this machine.
            "refused" => (9, Heard::default()),
            name => stub_http_server(name).await?,
        };
        let (payload, credential) = http_scenario(name, port);
        let result = executor.execute(&job(payload, credential)).await;
        let (got_output, _, _, got_error) = recorded(&result);
        if (got_output.as_str(), got_error.as_deref()) != (*output, *error) {
            differences.push(format!("{name}: {got_output} {got_error:?}"));
        }
        // Requests made once the answer is in (a reply, the DELETE) are
        // heard a moment later. The HTTP client names `Accept: */*` on a
        // request that names none, where Node's names none: the DELETE.
        tokio::time::sleep(Duration::from_millis(250)).await;
        let heard: Vec<String> = heard
            .requests
            .lock()
            .iter()
            .map(|request| request.replacen("\naccept: */*\n", "\n", 1))
            .collect();
        if heard != *requests {
            differences.push(format!("{name}: {heard:#?}"));
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
    Ok(())
}

/// Starts a full mock HTTP+SSE MCP server (protocol 2024-11-05):
/// - `POST /mcp` returns 405 Method Not Allowed (triggering SSE fallback)
/// - `GET /mcp` opens a `text/event-stream` and emits `event: endpoint`
/// - `POST /messages?session=sse-1` accepts JSON-RPC messages with 202 Accepted
///   and pushes correlated responses (and optional server-initiated requests)
///   onto the open SSE stream.
async fn spawn_legacy_sse_server(
    endpoint_event_data: String,
    mode: &'static str,
) -> Result<(u16, Arc<Mutex<Vec<String>>>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let sse_tx: Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>> =
        Arc::new(Mutex::new(None));

    let seen_clone = Arc::clone(&seen);
    let sse_tx_clone = Arc::clone(&sse_tx);
    let endpoint_data = Arc::new(endpoint_event_data);

    let app = Router::new().fallback(move |req: Request| {
        let seen = Arc::clone(&seen_clone);
        let sse_tx = Arc::clone(&sse_tx_clone);
        let endpoint_data = Arc::clone(&endpoint_data);
        async move {
            let method = req.method().as_str().to_string();
            let path = req
                .uri()
                .path_and_query()
                .map(|pq| pq.as_str().to_string())
                .unwrap_or_default();
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let body_bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                .await
                .unwrap_or_default();
            let body_text = String::from_utf8_lossy(&body_bytes).to_string();
            seen.lock()
                .push(format!("{method} {path} [{auth}] {body_text}"));

            if method == "POST" && path == "/mcp" {
                return answer(405, &[], Body::empty());
            }

            if method == "GET" && path == "/mcp" {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                let _ = tx.send(format!("event: endpoint\ndata: {}\n\n", endpoint_data));
                *sse_tx.lock() = Some(tx);
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    let chunk = rx.recv().await?;
                    Some((Ok::<_, std::io::Error>(bytes::Bytes::from(chunk)), rx))
                });
                return answer(
                    200,
                    &[("content-type", "text/event-stream")],
                    Body::from_stream(stream),
                );
            }

            if method == "POST" && path == "/messages?session=sse-1" {
                let parsed: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
                let rpc_method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
                let rpc_id = parsed.get("id").cloned();

                if rpc_method == "initialize" {
                    if let Some(tx) = sse_tx.lock().as_ref() {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "protocolVersion": "2024-11-05",
                                "serverInfo": { "name": "legacy-sse-srv", "version": "1.2.3" },
                                "capabilities": { "tools": {} },
                            }
                        });
                        let _ = tx.send(format!("event: message\ndata: {resp}\n\n"));
                    }
                    return answer(202, &[], Body::empty());
                }

                if rpc_method == "notifications/initialized" {
                    return answer(202, &[], Body::empty());
                }

                if rpc_method == "ping" {
                    if let Some(tx) = sse_tx.lock().as_ref() {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {}
                        });
                        let _ = tx.send(format!("event: message\ndata: {resp}\n\n"));
                    }
                    return answer(202, &[], Body::empty());
                }

                if rpc_method == "tools/list" {
                    let cursor = parsed
                        .get("params")
                        .and_then(|p| p.get("cursor"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(tx) = sse_tx.lock().as_ref() {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "tools": [{ "name": "restart_service", "cursorEcho": cursor }],
                                "nextCursor": "page-2"
                            }
                        });
                        let _ = tx.send(format!("event: message\ndata: {resp}\n\n"));
                    }
                    return answer(202, &[], Body::empty());
                }

                if rpc_method == "tools/call" {
                    if mode == "close_mid_call" {
                        // Drop the SSE sender so the GET event stream closes immediately.
                        *sse_tx.lock() = None;
                        return answer(202, &[], Body::empty());
                    }
                    if mode == "oversized_event" {
                        if let Some(tx) = sse_tx.lock().as_ref() {
                            let huge = "a".repeat(4096);
                            let _ = tx.send(format!("event: message\ndata: {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"text\":\"{huge}\"}}}}\n\n"));
                        }
                        return answer(202, &[], Body::empty());
                    }
                    if let Some(tx) = sse_tx.lock().as_ref() {
                        // Send a server-initiated ping + unknown method before the real answer.
                        let _ = tx.send(
                            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":77,\"method\":\"ping\"}\n\n"
                                .to_string(),
                        );
                        let _ = tx.send(
                            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":78,\"method\":\"sampling/createMessage\"}\n\n"
                                .to_string(),
                        );
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "content": [{ "type": "text", "text": "ok tok-sse-secret" }],
                                "isError": false
                            }
                        });
                        let _ = tx.send(format!("event: message\ndata: {resp}\n\n"));
                    }
                    return answer(202, &[], Body::empty());
                }

                // Server-initiated reply from the Runner (has no `method`).
                return answer(202, &[], Body::empty());
            }

            answer(404, &[], Body::empty())
        }
    });

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((port, seen))
}

#[tokio::test]
async fn legacy_http_sse_transport_supports_full_session_and_guards() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let sse_cred = Some(json!({
        "credentialType": "McpProxyHeaders",
        "headers": {
            "Authorization": "Bearer tok-sse-secret",
            "X-Env": "staging",
        }
    }));

    // 1. Full session: Initialize, Ping, ListTools (with cursor), CallTool (with server-initiated
    //    ping + unknown method replies and secret redaction).
    let (port, seen) = spawn_legacy_sse_server("/messages?session=sse-1".to_string(), "ok").await?;
    let base_http = || {
        http_with(json!({
            "http": { "url": format!("http://127.0.0.1:{port}/mcp"), "allowPrivateNetwork": true }
        }))
    };

    // Initialize
    let res = executor.execute(&job(base_http(), sse_cred.clone())).await;
    assert!(res.success, "Initialize failed: {:?}", res.error_message);
    let env: Value = serde_json::from_str(&res.output)?;
    assert_eq!(env["resolvedHttpTransport"], json!("Sse"));
    assert_eq!(env["result"]["protocolVersion"], json!("2024-11-05"));
    assert_eq!(env["result"]["serverInfo"]["name"], json!("legacy-sse-srv"));

    // Ping
    let mut ping_payload = base_http();
    ping_payload["operation"] = json!("Ping");
    let res = executor.execute(&job(ping_payload, sse_cred.clone())).await;
    assert!(res.success, "Ping failed: {:?}", res.error_message);
    let env: Value = serde_json::from_str(&res.output)?;
    assert_eq!(env["resolvedHttpTransport"], json!("Sse"));
    assert_eq!(env["result"], json!({}));

    // ListTools with cursor
    let mut list_payload = base_http();
    list_payload["operation"] = json!("ListTools");
    list_payload["params"] = json!({ "cursor": "page-1" });
    let res = executor.execute(&job(list_payload, sse_cred.clone())).await;
    assert!(res.success, "ListTools failed: {:?}", res.error_message);
    let env: Value = serde_json::from_str(&res.output)?;
    assert_eq!(env["resolvedHttpTransport"], json!("Sse"));
    assert_eq!(env["result"]["tools"][0]["name"], json!("restart_service"));
    assert_eq!(env["result"]["tools"][0]["cursorEcho"], json!("page-1"));
    assert_eq!(env["result"]["nextCursor"], json!("page-2"));

    // CallTool: verifies server-initiated ping/unknown method replies AND secret redaction.
    seen.lock().clear();
    let mut call_payload = base_http();
    call_payload["operation"] = json!("CallTool");
    call_payload["params"] = json!({ "name": "restart_service", "arguments": { "svc": "api" } });
    let res = executor.execute(&job(call_payload, sse_cred.clone())).await;
    assert!(res.success, "CallTool failed: {:?}", res.error_message);
    let env: Value = serde_json::from_str(&res.output)?;
    assert_eq!(env["resolvedHttpTransport"], json!("Sse"));
    assert_eq!(env["result"]["content"][0]["text"], json!("ok [REDACTED]"));
    assert!(!res.output.contains("tok-sse-secret"));

    let recorded_reqs = seen.lock().clone();
    assert!(
        recorded_reqs
            .iter()
            .any(|r| r.starts_with("GET /mcp [Bearer tok-sse-secret]")),
        "expected auth header on SSE GET: {recorded_reqs:#?}"
    );
    assert!(
        recorded_reqs
            .iter()
            .any(|r| r.contains(r#"{"jsonrpc":"2.0","id":77,"result":{}}"#)),
        "expected Runner reply to server-initiated ping over SSE: {recorded_reqs:#?}"
    );
    assert!(
        recorded_reqs.iter().any(|r| {
            r.contains(
                r#"{"jsonrpc":"2.0","id":78,"error":{"code":-32601,"message":"Method not found"}}"#,
            )
        }),
        "expected Runner -32601 reply to unknown server request over SSE: {recorded_reqs:#?}"
    );
    assert!(
        !recorded_reqs.iter().any(|r| r.starts_with("DELETE ")),
        "HTTP+SSE close must not send Streamable HTTP DELETE: {recorded_reqs:#?}"
    );

    // 2. Same-origin enforcement: cross-host, cross-port, and opaque-origin endpoints are refused.
    for bad_origin in [
        "https://evil.example/messages",
        "http://127.0.0.1:9/messages",
        "//evil.example/messages",
        "javascript:alert(1)",
    ] {
        let (bad_port, bad_seen) = spawn_legacy_sse_server(bad_origin.to_string(), "ok").await?;
        let payload = http_with(json!({
            "http": { "url": format!("http://127.0.0.1:{bad_port}/mcp"), "allowPrivateNetwork": true }
        }));
        let res = executor.execute(&job(payload, sse_cred.clone())).await;
        assert!(!res.success, "{bad_origin} must be refused");
        assert_eq!(
            res.error_message.as_deref(),
            Some("The server asked OneUptime to send its messages to another host. OneUptime only sends them to the host of the URL you gave."),
            "wrong error for {bad_origin}"
        );
        // Only the initial POST /mcp and GET /mcp occurred; no POST to the foreign endpoint.
        assert_eq!(
            bad_seen.lock().len(),
            2,
            "{bad_origin}: {:?}",
            *bad_seen.lock()
        );
    }

    // 3. Invalid URL in `event: endpoint` is refused with exact Node message.
    let (invalid_port, _) = spawn_legacy_sse_server("http://[invalid".to_string(), "ok").await?;
    let payload = http_with(json!({
        "http": { "url": format!("http://127.0.0.1:{invalid_port}/mcp"), "allowPrivateNetwork": true }
    }));
    let res = executor.execute(&job(payload, sse_cred.clone())).await;
    assert!(!res.success);
    assert_eq!(
        res.error_message.as_deref(),
        Some("The server's event stream gave an address for its messages that is not a URL.")
    );

    // 4. SSE stream closed mid-call returns Unreachable.
    let (close_port, _) =
        spawn_legacy_sse_server("/messages?session=sse-1".to_string(), "close_mid_call").await?;
    let mut close_payload = http_with(json!({
        "http": { "url": format!("http://127.0.0.1:{close_port}/mcp"), "allowPrivateNetwork": true }
    }));
    close_payload["operation"] = json!("CallTool");
    close_payload["params"] = json!({ "name": "restart_service", "arguments": {} });
    let res = executor
        .execute(&job(close_payload, sse_cred.clone()))
        .await;
    assert!(!res.success);
    let env: Value = serde_json::from_str(&res.output)?;
    assert_eq!(env["error"]["kind"], json!("Unreachable"));
    assert_eq!(
        res.error_message.as_deref(),
        Some("The server closed its event stream.")
    );

    // 5. SSE event exceeding `maxResponseBytes` is refused as TooLarge.
    let (big_port, _) =
        spawn_legacy_sse_server("/messages?session=sse-1".to_string(), "oversized_event").await?;
    let mut big_payload = http_with(json!({
        "http": { "url": format!("http://127.0.0.1:{big_port}/mcp"), "allowPrivateNetwork": true }
    }));
    big_payload["operation"] = json!("CallTool");
    big_payload["maxResponseBytes"] = json!(1024);
    big_payload["params"] = json!({ "name": "restart_service", "arguments": {} });
    let res = executor.execute(&job(big_payload, sse_cred)).await;
    assert!(!res.success);
    let env: Value = serde_json::from_str(&res.output)?;
    assert_eq!(env["error"]["kind"], json!("TooLarge"));
    assert_eq!(
        res.error_message.as_deref(),
        Some("The server sent an event larger than 1024 characters, more than OneUptime reads.")
    );

    Ok(())
}

#[tokio::test]
async fn a_token_is_reused_until_it_is_about_to_expire() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let (port, heard) = stub_http_server("oauth").await?;
    let (payload, credential) = http_scenario("oauth", port);
    for _ in 0..2 {
        let result = executor
            .execute(&job(payload.clone(), credential.clone()))
            .await;
        assert!(result.success, "{result:?}");
    }
    let token_requests = heard
        .requests
        .lock()
        .iter()
        .filter(|request| request.starts_with("POST /token"))
        .count();
    assert_eq!(
        token_requests, 2,
        "Basic, then the form; the second call reuses the token"
    );
    // A token answer whose lifetime is not a number, or none, lasts the
    // default.
    let (ping_port, _) = stub_http_server("ping").await?;
    for body in [
        r#"{"access_token":"tok-a","expires_in":"soon"}"#,
        r#"{"access_token":"tok-b","expires_in":"  "}"#,
        r#"{"access_token":"tok-c","expires_in":120}"#,
        r#"{"access_token":"tok-d","expires_in":"1e"}"#,
        r#"{"access_token":"tok-e"}"#,
    ] {
        let token_port = token_server(body).await?;
        let credential = json!({"credentialType": "McpProxyHeaders", "oauth": {"tokenUrl": format!("http://127.0.0.1:{token_port}/t"), "clientId": "id", "clientSecret": "secret-5"}});
        let (payload, _) = http_scenario("ping", ping_port);
        let result = executor.execute(&job(payload, Some(credential))).await;
        assert!(result.success, "{body}: {result:?}");
    }
    let credential = json!({"credentialType": "McpProxyHeaders", "oauth": {"tokenUrl": "http://127.0.0.1:9/t", "clientId": "id", "clientSecret": "secret-6"}});
    let (payload, _) = http_scenario("ping", ping_port);
    let result = executor.execute(&job(payload, Some(credential))).await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("The token URL could not be reached: The server refused the connection.")
    );
    Ok(())
}

/// A token URL on 127.0.0.1 that answers every request with `body`.
async fn token_server(body: &'static str) -> Result<u16, Box<dyn std::error::Error>> {
    let app = Router::new().fallback(move || async move { json_answer(200, body) });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(port)
}

#[tokio::test]
async fn a_target_the_egress_check_refuses_is_refused_in_nodes_words() -> TestResult {
    let tmp = TempDir::new()?;
    let mut executor = runner(tmp.path(), &[])?;
    executor.mcp_egress_allowlist.clear();
    let target = |url: &str, allow_private: bool| {
        http_with(json!({"http": {"url": url, "allowPrivateNetwork": allow_private}}))
    };
    for (name, url, allow_private) in [
        ("loopback", "http://127.0.0.1:9/mcp", true),
        ("loopback6", "http://[::1]:9/mcp", true),
        ("private", "http://10.1.2.3/mcp", false),
        ("mapped", "http://[::ffff:7f00:1]/mcp", true),
        ("resolveFails", "http://name.invalid/mcp", true),
    ] {
        let expected = NODE_EGRESS
            .iter()
            .find(|(vector, _)| *vector == name)
            .map(|(_, message)| *message);
        let result = executor
            .execute(&job(target(url, allow_private), None))
            .await;
        assert_eq!(result.error_message.as_deref(), expected, "{name}");
    }
    // A name that resolves to a refused address is refused for that
    // address, whichever of the machine's this name resolves to first.
    let result = executor
        .execute(&job(target("http://localhost:9/mcp", true), None))
        .await;
    let message = result.error_message.unwrap_or_default();
    assert!(
        message == "Private MCP server host localhost resolves to 127.0.0.1, which is not allowed: loopback address."
            || message == "Private MCP server host localhost resolves to ::1, which is not allowed: loopback address.",
        "{message}"
    );
    // A deployment that blocks private addresses says no more than that a
    // name could not be reached.
    let mut env = runner_environment(tmp.path());
    env.insert("BILLING_ENABLED".to_string(), "true".to_string());
    executor.base_env_override = Some(env);
    for url in ["http://localhost:9/mcp", "http://nonexistent.invalid/mcp"] {
        let result = executor.execute(&job(target(url, true), None)).await;
        let host = url
            .trim_start_matches("http://")
            .split(':')
            .next()
            .unwrap_or_default();
        let host = host.trim_end_matches("/mcp");
        assert_eq!(
            result.error_message,
            Some(format!(
                "Private MCP server host {host} could not be reached."
            )),
        );
    }
    let mut env = runner_environment(tmp.path());
    env.insert(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES".to_string(),
        " TRUE ".to_string(),
    );
    executor.base_env_override = Some(env);
    let result = executor
        .execute(&job(target("http://localhost:9/mcp", true), None))
        .await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("Private MCP server host localhost could not be reached.")
    );
    // The token URL is checked as the server is, and before it.
    executor.base_env_override = Some(runner_environment(tmp.path()));
    let credential = json!({"credentialType": "McpProxyHeaders", "oauth": {"tokenUrl": "http://127.0.0.1:9/t", "clientId": "id", "clientSecret": "secret-9"}});
    let result = executor
        .execute(&job(
            target("http://10.255.255.1/mcp", true),
            Some(credential),
        ))
        .await;
    assert_eq!(recorded(&result).0, NODE_TOKEN_REFUSED_BY_EGRESS);
    Ok(())
}

#[tokio::test]
async fn a_request_goes_through_the_outbound_proxy_the_runner_is_given() -> TestResult {
    let tmp = TempDir::new()?;
    let mut executor = runner(tmp.path(), &[])?;
    executor.mcp_egress_allowlist.clear();
    // The proxy, which answers as the server would.
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = Router::new().fallback({
        let asked = asked.clone();
        move |request: Request| {
            let asked = asked.clone();
            async move {
                asked
                    .lock()
                    .push(format!("{} {}", request.method(), request.uri()));
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let body = String::from_utf8_lossy(&body).into_owned();
                match body {
                    body if body.contains("\"initialize\"") => json_answer(200, INIT_ANSWER),
                    body if body.contains("\"ping\"") => {
                        json_answer(200, r#"{"jsonrpc":"2.0","id":2,"result":{}}"#)
                    }
                    _ => answer(202, &[], Body::empty()),
                }
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let mut env = runner_environment(tmp.path());
    env.insert("HTTP_PROXY".to_string(), format!("http://127.0.0.1:{port}"));
    executor.base_env_override = Some(env);
    let payload = http_with(
        json!({"operation": "Ping", "http": {"url": "http://10.255.255.1/mcp", "allowPrivateNetwork": true}}),
    );
    let result = executor.execute(&job(payload, None)).await;
    assert_eq!(recorded(&result).0, NODE_VIA_PROXY);
    assert_eq!(asked.lock().as_slice(), NODE_PROXIED);
    // A name the Runner may reach is reached at the addresses it was
    // checked at.
    let (port, _) = stub_http_server("ping").await?;
    let mut executor = runner(tmp.path(), &[])?;
    executor.base_env_override = Some(runner_environment(tmp.path()));
    let payload = http_with(
        json!({"operation": "Ping", "http": {"url": format!("http://localhost:{port}/mcp"), "allowPrivateNetwork": true}}),
    );
    let result = executor.execute(&job(payload, None)).await;
    assert!(result.success, "{result:?}");
    Ok(())
}

#[tokio::test]
async fn a_server_that_closes_the_connection_or_ends_the_session_is_described_as_node_does(
) -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    // A server that takes the connection and closes it without answering.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            drop(socket);
        }
    });
    let (payload, _) = http_scenario("ping", port);
    let result = executor.execute(&job(payload, None)).await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("The server closed the connection.")
    );
    // A server that ends the session it just started, every time.
    let heard: Heard = Arc::default();
    let app = Router::new()
        .fallback(|State(heard): State<Heard>, request: Request| async move {
            let body = axum::body::to_bytes(request.into_body(), 1 << 20).await.unwrap_or_default();
            let body = String::from_utf8_lossy(&body).into_owned();
            heard.requests.lock().push(body.clone());
            match body {
                body if body.contains("\"initialize\"") => {
                    let id = serde_json::from_str::<Value>(&body).ok().and_then(|message| message.get("id").cloned()).unwrap_or(Value::Null);
                    let answer_body = json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-06-18"}}).to_string();
                    answer(200, &[("content-type", "application/json"), ("mcp-session-id", "s")], answer_body)
                }
                body if body.contains("notifications/initialized") => answer(202, &[], Body::empty()),
                _ => answer(404, &[], Body::empty()),
            }
        })
        .with_state(heard.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (payload, _) = http_scenario("ping", port);
    let result = executor.execute(&job(payload, None)).await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("The server ended the session again as soon as it was started (HTTP 404).")
    );
    let initializes = heard
        .requests
        .lock()
        .iter()
        .filter(|body| body.contains("\"initialize\""))
        .count();
    assert_eq!(initializes, 2);
    Ok(())
}

/// A server on 127.0.0.1 that does what `serve` does with each connection
/// it takes, keeping each open until the test ends; its port.
async fn raw_server<F, Fut>(serve: F) -> Result<u16, Box<dyn std::error::Error>>
where
    F: Fn(tokio::net::TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Option<tokio::net::TcpStream>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let mut kept = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            kept.extend(serve(socket).await);
        }
    });
    Ok(port)
}

/// Reads what a client sends until its request's head has come.
async fn read_head(socket: &mut tokio::net::TcpStream) {
    use tokio::io::AsyncReadExt as _;
    let mut head = Vec::new();
    let mut chunk = [0u8; 4096];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        match tokio::time::timeout(Duration::from_secs(5), socket.read(&mut chunk)).await {
            Ok(Ok(read)) if read > 0 => head.extend_from_slice(&chunk[..read]),
            _ => return,
        }
    }
}

/// Answers each connection with `reply` once its request's head has come,
/// and keeps it open if `hold`.
async fn replying_server(
    reply: &'static str,
    hold: bool,
) -> Result<u16, Box<dyn std::error::Error>> {
    raw_server(move |mut socket| async move {
        use tokio::io::AsyncWriteExt as _;
        read_head(&mut socket).await;
        let _ = socket.write_all(reply.as_bytes()).await;
        hold.then_some(socket)
    })
    .await
}

#[tokio::test]
async fn a_server_or_token_url_that_answers_badly_is_described_as_node_does() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let call = |port: u16, changes: Value, credential: Option<Value>| {
        let (mut payload, _) = http_scenario("initialize", port);
        if let (Value::Object(payload), Value::Object(changes)) = (&mut payload, changes) {
            payload.extend(changes);
        }
        job(payload, credential)
    };
    // A server that answers the InitializeRequest's POST, then is gone
    // before the GET that looks for an event stream.
    let port = ou_runtime::testing::port_of_its_own()?;
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        if let Ok((mut socket, _)) = listener.accept().await {
            drop(listener);
            read_head(&mut socket).await;
            let _ = socket
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    });
    let result = executor
        .execute(&call(port, json!({"timeoutMs": 2000}), None))
        .await;
    assert_eq!(recorded(&result).0, NODE_PROBE_GONE);
    // A server that closes the connection in the middle of its answer.
    let port = replying_server(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"jsonrpc\"",
        false,
    )
    .await?;
    let result = executor.execute(&call(port, json!({}), None)).await;
    assert_eq!(recorded(&result).0, NODE_CUT_BODY);
    // A server that does not speak HTTP: Node says "Could not reach the
    // server: Parse Error: Expected HTTP/, RTSP/ or ICE/", in its HTTP
    // parser's words, where the Runner's are its own.
    let port = replying_server("HELLO\r\n\r\n", false).await?;
    let result = executor.execute(&call(port, json!({}), None)).await;
    assert!(
        result
            .error_message
            .as_deref()
            .is_some_and(|message| message.starts_with("Could not reach the server: ")),
        "{result:?}"
    );
    // A token URL that never answers, and one that stops in its answer.
    let oauth = |port: u16, secret: &str| {
        Some(
            json!({"credentialType": "McpProxyHeaders", "oauth": {"tokenUrl": format!("http://127.0.0.1:{port}/t"), "clientId": "id", "clientSecret": secret}}),
        )
    };
    let silent = raw_server(|socket| async move { Some(socket) }).await?;
    let result = executor
        .execute(&call(
            silent,
            json!({"timeoutMs": 1000}),
            oauth(silent, "secret-7"),
        ))
        .await;
    assert_eq!(recorded(&result).0, NODE_TOKEN_HANG);
    let stalled = replying_server(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{",
        true,
    )
    .await?;
    let result = executor
        .execute(&call(
            stalled,
            json!({"timeoutMs": 1000}),
            oauth(stalled, "secret-8"),
        ))
        .await;
    assert_eq!(recorded(&result).0, NODE_TOKEN_STALL);
    Ok(())
}

#[tokio::test]
async fn a_token_request_under_way_at_the_deadline_ends_as_node_ends_it() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    // The token URL refuses the client's Basic sign-in 400 ms into the
    // call's 1000, then never answers the request made the other way, whose
    // own timeout ends 400 ms after the call's deadline. Node's call timer
    // does not cut a token request short, so Node describes how that
    // request ended (measured on Node, which waited 1405 ms).
    let asked = Arc::new(AtomicUsize::new(0));
    let port = raw_server(move |mut socket| {
        let first = asked.fetch_add(1, Ordering::SeqCst) == 0;
        async move {
            use tokio::io::AsyncWriteExt as _;
            if first {
                read_head(&mut socket).await;
                tokio::time::sleep(Duration::from_millis(400)).await;
                let body = r#"{"error":"invalid_client"}"#;
                let refusal = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(refusal.as_bytes()).await;
            }
            Some(socket)
        }
    })
    .await?;
    let (mut payload, _) = http_scenario("initialize", port);
    if let Value::Object(payload) = &mut payload {
        payload.insert("timeoutMs".to_string(), json!(1000));
    }
    let credential = json!({"credentialType": "McpProxyHeaders", "oauth": {"tokenUrl": format!("http://127.0.0.1:{port}/t"), "clientId": "id", "clientSecret": "secret-9"}});
    let result = executor.execute(&job(payload, Some(credential))).await;
    assert_eq!(recorded(&result).0, NODE_TOKEN_HANG);
    Ok(())
}

/// An HTTPS server on 127.0.0.1 presenting `chain`, signed with `key`, that
/// answers nothing; its port.
async fn tls_server(
    chain: Vec<rustls::pki_types::CertificateDer<'static>>,
    key: &rcgen::KeyPair,
) -> Result<u16, Box<dyn std::error::Error>> {
    let key = rustls::pki_types::PrivateKeyDer::from(rustls::pki_types::PrivatePkcs8KeyDer::from(
        key.serialize_der(),
    ));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    raw_server(move |socket| {
        let acceptor = acceptor.clone();
        async move {
            acceptor
                .accept(socket)
                .await
                .ok()
                .map(|_| None)
                .unwrap_or(None)
        }
    })
    .await
}

/// A CA's parameters, named `name`.
fn ca_params(name: &str) -> Result<rcgen::CertificateParams, rcgen::Error> {
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, name);
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    Ok(params)
}

#[tokio::test]
async fn a_server_whose_certificate_is_not_trusted_is_refused_in_nodes_words() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let call = |port: u16| {
        job(
            http_with(
                json!({"http": {"url": format!("https://localhost:{port}/mcp"), "allowPrivateNetwork": true}}),
            ),
            None,
        )
    };
    // A certificate that signs itself.
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])?;
    let port = tls_server(vec![certified.cert.der().clone()], &certified.signing_key).await?;
    assert_eq!(
        recorded(&executor.execute(&call(port)).await).0,
        NODE_SELF_SIGNED
    );
    // A chain that ends at a CA nothing trusted signed, which Node names no
    // code for.
    let root =
        rcgen::CertifiedIssuer::self_signed(ca_params("Root A")?, rcgen::KeyPair::generate()?)?;
    let intermediate = rcgen::CertifiedIssuer::signed_by(
        ca_params("Inter A")?,
        rcgen::KeyPair::generate()?,
        &root,
    )?;
    let leaf_key = rcgen::KeyPair::generate()?;
    let leaf = rcgen::CertificateParams::new(vec!["localhost".to_string()])?
        .signed_by(&leaf_key, &intermediate)?;
    let port = tls_server(
        vec![leaf.der().clone(), intermediate.der().clone()],
        &leaf_key,
    )
    .await?;
    assert_eq!(
        recorded(&executor.execute(&call(port)).await).0,
        NODE_UNKNOWN_ISSUER
    );
    Ok(())
}

#[tokio::test]
async fn a_token_url_is_asked_the_way_it_last_took_the_client() -> TestResult {
    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    // Phase 1 takes the client's credentials in the form only, phase 2 in
    // Basic only; the token lasts 30 seconds, too short to be reused.
    let phase = Arc::new(AtomicUsize::new(1));
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = Router::new().fallback({
        let (phase, asked) = (phase.clone(), asked.clone());
        move |request: Request| {
            let (phase, asked) = (phase.clone(), asked.clone());
            async move {
                let basic = request.headers().contains_key("authorization");
                if request.uri().path() != "/token" {
                    let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                        .await
                        .unwrap_or_default();
                    return match String::from_utf8_lossy(&body).contains("\"initialize\"") {
                        true => json_answer(200, INIT_ANSWER),
                        false => answer(202, &[], Body::empty()),
                    };
                }
                let phase = phase.load(Ordering::SeqCst);
                asked
                    .lock()
                    .push(format!("{phase} {}", if basic { "basic" } else { "post" }));
                match (phase == 1) != basic {
                    true => json_answer(200, r#"{"access_token":"tok-flip","expires_in":30}"#),
                    false => json_answer(401, r#"{"error":"invalid_client"}"#),
                }
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (payload, _) = http_scenario("initialize", port);
    let credential = json!({"credentialType": "McpProxyHeaders", "oauth": {"tokenUrl": format!("http://127.0.0.1:{port}/token"), "clientId": "flip", "clientSecret": "secret-flip"}});
    for next in [2, 2] {
        let result = executor
            .execute(&job(payload.clone(), Some(credential.clone())))
            .await;
        assert!(result.success, "{result:?}");
        phase.store(next, Ordering::SeqCst);
    }
    assert_eq!(asked.lock().as_slice(), NODE_TOKEN_METHODS);
    Ok(())
}

/// What Node's `validateMcpProxyRequest` says of each of `refused_requests()`.
const NODE_REQUEST_REFUSALS: &[&str] = &[
    r#"MCP proxy request payload must be an object."#,
    r#"Unsupported MCP proxy protocol version: 2."#,
    r#"Unsupported MCP proxy protocol version: 1."#,
    r#"Unsupported MCP proxy protocol version: undefined."#,
    r#"Unsupported MCP proxy protocol version: 1,,2."#,
    r#"MCP proxy request requires a requestId."#,
    r#"MCP proxy request requires a requestId."#,
    r#"MCP proxy request requires a serverId."#,
    r#"MCP proxy request transportMode must be PrivateHttp or Stdio."#,
    r#"MCP proxy request operation must be Initialize, ListTools, CallTool, or Ping."#,
    r#"MCP proxy request timeoutMs must be between 1000 and 3600000."#,
    r#"MCP proxy request timeoutMs must be between 1000 and 3600000."#,
    r#"MCP proxy request maxResponseBytes must be between 1024 and 2097152."#,
    r#"Stdio MCP proxy request cannot include http config."#,
    r#"PrivateHttp MCP proxy request cannot include stdio config."#,
    r#"PrivateHttp MCP proxy request requires an http target object."#,
    r#"PrivateHttp MCP proxy request requires an http target object."#,
    r#"Private HTTP MCP target URL is required."#,
    r#"Private HTTP MCP target URL can be at most 2048 characters long."#,
    r#"Private HTTP MCP target URL cannot contain control characters or null bytes."#,
    r#"Private HTTP MCP target URL is not a valid URL."#,
    r#"Private HTTP MCP target URL must use http:// or https://."#,
    r#"Private HTTP MCP target URL cannot contain embedded credentials. Configure Authentication instead."#,
    r#"Private HTTP MCP target URL points to a blocked cloud metadata host."#,
    r#"Private HTTP MCP target URL points to a blocked cloud metadata host."#,
    r#"Private HTTP MCP target URL points to a blocked cloud metadata host."#,
    r#"Private HTTP MCP target URL points to a blocked cloud metadata host."#,
    r#"Stdio configuration must be an object."#,
    r#"Stdio command must be a non-empty string."#,
    r#"Stdio command is required."#,
    r#"Stdio command can be at most 512 characters long."#,
    r#"Stdio command cannot contain control characters or null bytes."#,
    r#"Stdio command cannot contain whitespace, quotes, or shell metacharacters."#,
    r#"Stdio command cannot start with '-'."#,
    r#"Stdio command with a path separator must be an absolute path starting with '/'."#,
    r#"Stdio command path cannot contain '.' or '..' traversal segments or end with '/'."#,
    r#"Stdio command path cannot contain '.' or '..' traversal segments or end with '/'."#,
    r#"Stdio args must be an array of strings."#,
    r#"Stdio args can have at most 64 entries."#,
    r#"Each stdio argument must be a string."#,
    r#"Each stdio argument can be at most 4096 characters long."#,
    r#"Stdio arguments cannot contain null bytes."#,
    r#"Stdio workingDirectory must be an absolute path string."#,
    r#"Stdio workingDirectory can be at most 1024 characters long."#,
    r#"Stdio workingDirectory cannot contain control characters or null bytes."#,
    r#"Stdio workingDirectory must be an absolute path."#,
    r#"Stdio workingDirectory cannot contain '..' traversal segments."#,
    r#"Stdio env must be an object of string names and values."#,
    r#"Stdio env can have at most 32 entries."#,
    r#"Stdio env key "1BAD" is not a valid environment variable name."#,
    r#"Stdio env key "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" is not a valid environment variable name."#,
    r#"Stdio env key "ld_preload" is reserved and cannot be set by an MCP server configuration."#,
    r#"Stdio env key "ONEUPTIME_RUNNER_KEY" is reserved and cannot be set by an MCP server configuration."#,
    r#"Stdio env value for "A" must be a string."#,
    r#"Stdio env value for "A" can be at most 4096 characters long."#,
    r#"Stdio env value for "A" cannot contain null bytes."#,
    r#"MCP proxy request params must be a JSON object."#,
    r#"CallTool MCP proxy request requires params.name."#,
    r#"CallTool MCP proxy request requires params.name."#,
    r#"CallTool MCP proxy request params.arguments must be an object."#,
    r#"MCP proxy request clientInfo must have name and version."#,
    r#"MCP proxy request clientInfo must have name and version."#,
];

/// What Node's `extractMcpProxyCredentials` says of each of `refused_credentials()`.
const NODE_CREDENTIAL_REFUSALS: &[&str] = &[
    r#"MCP proxy credential must be an object."#,
    r#"MCP proxy received an unrecognized credential type."#,
    r#"MCP proxy credential headers must be an object."#,
    r#"MCP proxy credential contained a disallowed or invalid header "Bad Name"."#,
    r#"MCP proxy credential contained a disallowed or invalid header "user-agent"."#,
    r#"MCP proxy credential contained a disallowed or invalid header "X-A"."#,
    r#"MCP proxy credential contained a disallowed or invalid header "XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"."#,
    r#"MCP proxy OAuth credential must be an object."#,
    r#"MCP proxy OAuth tokenUrl is invalid: Private HTTP MCP target URL must use http:// or https://."#,
    r#"MCP proxy OAuth credential requires clientId and clientSecret."#,
];

/// Node's envelope, success, exit code and error for each stdio scenario,
/// and the lines its client wrote to the server.
const NODE_STDIO: &[StdioVector] = &[
    (
        "initialize",
        r#"{"version":1,"requestId":"req-initialize","ok":true,"operation":"Initialize","transportMode":"Stdio","result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"stub","version":"0.1"},"capabilities":{"tools":{}},"zeta":1,"alpha":2},"durationMs":0}"#,
        true,
        Some(0),
        None,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
"#,
    ),
    (
        "ping",
        r#"{"version":1,"requestId":"req-ping","ok":true,"operation":"Ping","transportMode":"Stdio","result":{},"durationMs":0}"#,
        true,
        Some(0),
        None,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0","title":"T"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"ping","params":{}}
{"jsonrpc":"2.0","id":7,"result":{}}
{"jsonrpc":"2.0","id":8,"error":{"code":-32601,"message":"Method not found"}}
"#,
    ),
    (
        "list",
        r#"{"version":1,"requestId":"req-list","ok":true,"operation":"ListTools","transportMode":"Stdio","result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}}],"nextCursor":"c2"},"durationMs":0}"#,
        true,
        Some(0),
        None,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"cursor":"c1"}}
"#,
    ),
    (
        "call",
        r#"{"version":1,"requestId":"req-call","ok":true,"operation":"CallTool","transportMode":"Stdio","result":{"content":[{"type":"text","text":"token [REDACTED]"}],"isError":false},"durationMs":0}"#,
        true,
        Some(0),
        None,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"a":"x","b":1}}}
"#,
    ),
    (
        "rpcerror",
        r#"{"version":1,"requestId":"req-rpcerror","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"ServerError","message":"The stdio MCP server answered with an error (code -32000): boom","rpcCode":-32000},"durationMs":0}"#,
        false,
        None,
        Some(r#"The stdio MCP server answered with an error (code -32000): boom"#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "noversion",
        r#"{"version":1,"requestId":"req-noversion","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"NotAnMcpServer","message":"The stdio server answered initialize without a protocolVersion."},"durationMs":0}"#,
        false,
        None,
        Some(r#"The stdio server answered initialize without a protocolVersion."#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "nojson",
        r#"{"version":1,"requestId":"req-nojson","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"NotAnMcpServer","message":"The stdio MCP server wrote a non-JSON line to stdout."},"durationMs":0}"#,
        false,
        None,
        Some(r#"The stdio MCP server wrote a non-JSON line to stdout."#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "exit",
        r#"{"version":1,"requestId":"req-exit","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"Unreachable","message":"The stdio MCP server exited before answering (exit code 3): fatal: no config"},"durationMs":0}"#,
        false,
        None,
        Some(r#"The stdio MCP server exited before answering (exit code 3): fatal: no config"#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "signal",
        r#"{"version":1,"requestId":"req-signal","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"Unreachable","message":"The stdio MCP server exited before answering (signal SIGTERM)."},"durationMs":0}"#,
        false,
        None,
        Some(r#"The stdio MCP server exited before answering (signal SIGTERM)."#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "silent",
        r#"{"version":1,"requestId":"req-silent","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"TimedOut","message":"Stdio MCP server did not answer within 5000 ms."},"durationMs":0}"#,
        false,
        None,
        Some(r#"Stdio MCP server did not answer within 5000 ms."#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "large",
        r#"{"version":1,"requestId":"req-large","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"TooLarge","message":"The stdio MCP server sent more than 1 KB in one answer, more than OneUptime reads."},"durationMs":0}"#,
        false,
        None,
        Some(
            r#"The stdio MCP server sent more than 1 KB in one answer, more than OneUptime reads."#,
        ),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "tail",
        r#"{"version":1,"requestId":"req-tail","ok":true,"operation":"Initialize","transportMode":"Stdio","result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"stub","version":"0.1"},"capabilities":{"tools":{}},"zeta":1,"alpha":2},"durationMs":0}"#,
        true,
        Some(0),
        None,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "listnotools",
        r#"{"version":1,"requestId":"req-listnotools","ok":true,"operation":"ListTools","transportMode":"Stdio","result":{},"durationMs":0}"#,
        true,
        Some(0),
        None,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
"#,
    ),
    (
        "notallowed",
        r#"{"version":1,"requestId":"req-notallowed","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"AddressNotAllowed","message":"Executable \"/bin/cat\" is not in this Runner's ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST allowlist."},"durationMs":0}"#,
        false,
        None,
        Some(
            r#"Executable "/bin/cat" is not in this Runner's ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST allowlist."#,
        ),
        r#""#,
    ),
    (
        "notfound",
        r#"{"version":1,"requestId":"req-notfound","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"Unreachable","message":"Executable \"/nonexistent/mcp-server\" was not found on this Runner."},"durationMs":0}"#,
        false,
        None,
        Some(r#"Executable "/nonexistent/mcp-server" was not found on this Runner."#),
        r#""#,
    ),
    (
        "notexecutable",
        r#"{"version":1,"requestId":"req-notexecutable","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"Unreachable","message":"Executable \"{tmp}/not-executable\" is not executable on this Runner."},"durationMs":0}"#,
        false,
        None,
        Some(r#"Executable "{tmp}/not-executable" is not executable on this Runner."#),
        r#""#,
    ),
];

/// Node's envelope: stdioDisabled.
const NODE_STDIO_DISABLED: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"AddressNotAllowed","message":"Stdio MCP execution is disabled on this Runner. Set ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST to allowlist approved executables."},"durationMs":0}"#;

/// Node's envelope: invalidEnvelope.
const NODE_INVALID_ENVELOPE: &str = r#"{"version":1,"requestId":"r2","ok":false,"operation":"Ping","transportMode":"Stdio","error":{"kind":"Other","message":"Unsupported MCP proxy protocol version: 3."},"durationMs":0}"#;

/// Node's envelope: credentialEnvelope.
const NODE_CREDENTIAL_ENVELOPE: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"ListTools","transportMode":"Stdio","error":{"kind":"SignInRefused","message":"MCP proxy received an unrecognized credential type."},"durationMs":0}"#;

/// Node's envelope and error for each HTTP scenario, and the requests the
/// server saw: method and path, the headers named in `RECORDED_HEADERS`,
/// then the body.
const NODE_HTTP: &[(&str, &str, Option<&str>, &[&str])] = &[
    (
        "initialize",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"Initialize","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"stub","version":"0.1"},"capabilities":{"tools":{}},"instructions":"use it"},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: UA/2
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"n","version":"v","title":"T"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: UA/2
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-1
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"DELETE /mcp
user-agent: UA/2
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-1
x-key: key-value-1

"#,
        ],
    ),
    (
        "list",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"ListTools","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"tools":[{"name":"b","z":1,"a":2},{"name":"[REDACTED]"}],"nextCursor":"n2"},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-2
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-2
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"cursor":"c9"}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-2
x-key: key-value-1

{"jsonrpc":"2.0","id":9,"result":{}}"#,
            r#"DELETE /mcp
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-2
x-key: key-value-1

"#,
        ],
    ),
    (
        "call",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"CallTool","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"content":[{"type":"text","text":"[REDACTED] and [REDACTED]"}],"isError":false},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"a":1}}}"#,
        ],
    ),
    (
        "ping",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"Ping","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-03-26
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-03-26
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"ping","params":{}}"#,
        ],
    ),
    (
        "listNoTools",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"ListTools","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"tools":[]},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-03-26
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ],
    ),
    (
        "signInRefused",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"SignInRefused","message":"The server refused the sign-in (HTTP 401): bad token [redacted] It asks for an OAuth sign-in in a browser, which OneUptime cannot do for an unattended investigation. Use a bearer token or custom headers it accepts, or OAuth client credentials.","status":401},"durationMs":0}"#,
        Some(
            r#"The server refused the sign-in (HTTP 401): bad token [redacted] It asks for an OAuth sign-in in a browser, which OneUptime cannot do for an unattended investigation. Use a bearer token or custom headers it accepts, or OAuth client credentials."#,
        ),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "serverError",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"ServerError","message":"The server answered with HTTP 503: upstream xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx…","status":503},"durationMs":0}"#,
        Some(
            r#"The server answered with HTTP 503: upstream xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx…"#,
        ),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "notMcp",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server did not answer as an MCP server: a POST of the InitializeRequest got HTTP 404, and a GET for an event stream got HTTP 404 (text/html).","status":404},"durationMs":0}"#,
        Some(
            r#"The server did not answer as an MCP server: a POST of the InitializeRequest got HTTP 404, and a GET for an event stream got HTTP 404 (text/html)."#,
        ),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"GET /mcp
accept: text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

"#,
        ],
    ),
    (
        "legacySse",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server answered with HTTP 405.","status":405},"durationMs":0}"#,
        Some(r#"The server answered with HTTP 405."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"GET /mcp
accept: text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

"#,
            r#"POST /messages
content-type: application/json
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
        ],
    ),
    (
        "sessionEnded",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server's answer did not answer the request."},"durationMs":0}"#,
        Some(r#"The server's answer did not answer the request."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s161
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s161
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
        ],
    ),
    (
        "rpcError",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"ServerError","message":"The server answered with an error (code -32602.5): bad [redacted]","rpcCode":-32602.5},"durationMs":0}"#,
        Some(r#"The server answered with an error (code -32602.5): bad [redacted]"#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
        ],
    ),
    (
        "wrongType",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server answered with text/plain; [redacted], not JSON or an event stream."},"durationMs":0}"#,
        Some(r#"The server answered with text/plain; [redacted], not JSON or an event stream."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
        ],
    ),
    (
        "wrongTypeInit",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server answered the InitializeRequest with no content type, not JSON or an event stream, so it is not an MCP server."},"durationMs":0}"#,
        Some(
            r#"The server answered the InitializeRequest with no content type, not JSON or an event stream, so it is not an MCP server."#,
        ),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "redirect",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server answered with a redirect (HTTP 307). Use the address it redirects to as the URL.","status":307},"durationMs":0}"#,
        Some(
            r#"The server answered with a redirect (HTTP 307). Use the address it redirects to as the URL."#,
        ),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "tooLarge",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"TooLarge","message":"The server sent more than 1 KB in one answer, more than OneUptime reads."},"durationMs":0}"#,
        Some(r#"The server sent more than 1 KB in one answer, more than OneUptime reads."#),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "envelopeTooLarge",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"TooLarge","message":"The MCP server sent more than 1 KB in one answer, more than OneUptime reads."},"durationMs":0}"#,
        Some(r#"The MCP server sent more than 1 KB in one answer, more than OneUptime reads."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
        ],
    ),
    (
        "noAnswer",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server's answer did not answer the request."},"durationMs":0}"#,
        Some(r#"The server's answer did not answer the request."#),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "notJson",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server sent a message that is not JSON."},"durationMs":0}"#,
        Some(r#"The server sent a message that is not JSON."#),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "streamEnds",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server closed its event stream before it answered."},"durationMs":0}"#,
        Some(r#"The server closed its event stream before it answered."#),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "slow",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"TimedOut","message":"The server did not answer in time."},"durationMs":0}"#,
        Some(r#"The server did not answer in time."#),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
    (
        "oauth",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"CallTool","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"echo":"[REDACTED] [REDACTED]"},"durationMs":0}"#,
        None,
        &[
            r#"POST /token
content-type: application/x-www-form-urlencoded
accept: application/json
authorization: Basic aWQlM0ExJTIwJUMzJUE5OnMzY3JldC12YWx1ZQ==

grant_type=client_credentials&scope=a+b"#,
            r#"POST /token
content-type: application/x-www-form-urlencoded
accept: application/json

grant_type=client_credentials&scope=a+b&client_id=id%3A1+%C3%A9&client_secret=s3cret-value"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer at-123456

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer at-123456
mcp-protocol-version: 2025-06-18

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer at-123456
mcp-protocol-version: 2025-06-18

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
        ],
    ),
    (
        "oauthRefused",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"TokenRequestFailed","message":"The token URL refused the request (HTTP 400, invalid_scope).","status":400},"durationMs":0}"#,
        Some(r#"The token URL refused the request (HTTP 400, invalid_scope)."#),
        &[r#"POST /token2
content-type: application/x-www-form-urlencoded
accept: application/json
authorization: Basic aWQ6c2VjcmV0LTI=

grant_type=client_credentials"#],
    ),
    (
        "oauthNoToken",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"TokenRequestFailed","message":"The token URL answered without an access token."},"durationMs":0}"#,
        Some(r#"The token URL answered without an access token."#),
        &[r#"POST /token3
content-type: application/x-www-form-urlencoded
accept: application/json
authorization: Basic aWQ6c2VjcmV0LTM=

grant_type=client_credentials"#],
    ),
    (
        "oauthBothRefused",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"TokenRequestFailed","message":"The token URL refused the client ID and secret (HTTP 401)."},"durationMs":0}"#,
        Some(r#"The token URL refused the client ID and secret (HTTP 401)."#),
        &[
            r#"POST /token4
content-type: application/x-www-form-urlencoded
accept: application/json
authorization: Basic aWQ6c2VjcmV0LTQ=

grant_type=client_credentials"#,
            r#"POST /token4
content-type: application/x-www-form-urlencoded
accept: application/json

grant_type=client_credentials&client_id=id&client_secret=secret-4"#,
        ],
    ),
    (
        "refused",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"Unreachable","message":"The server refused the connection."},"durationMs":0}"#,
        Some(r#"The server refused the connection."#),
        &[],
    ),
];

/// Node's refusal of each target the egress check is tried with. Node's
/// resolver failed as `name.invalid` does: "getaddrinfo ENOTFOUND <host>".
const NODE_EGRESS: &[(&str, &str)] = &[
    (
        "loopback",
        r#"Private MCP server host 127.0.0.1 is not allowed: loopback address."#,
    ),
    (
        "loopback6",
        r#"Private MCP server host ::1 is not allowed: loopback address."#,
    ),
    (
        "private",
        r#"Private MCP server host 10.1.2.3 is not allowed: private network address."#,
    ),
    (
        "mapped",
        r#"Private MCP server host ::ffff:7f00:1 is not allowed: loopback address."#,
    ),
    (
        "resolveFails",
        r#"Could not resolve private mcp server host name.invalid: getaddrinfo ENOTFOUND name.invalid"#,
    ),
];

/// Node's envelope, success, exit code and error for more stdio scenarios,
/// and the lines its client wrote to the server.
const NODE_STDIO_MORE: &[StdioVector] = &[
    (
        "closeout",
        r#"{"version":1,"requestId":"req-closeout","ok":false,"operation":"Initialize","transportMode":"Stdio","error":{"kind":"TimedOut","message":"Stdio MCP server did not answer within 5000 ms."},"durationMs":0}"#,
        false,
        None,
        Some(r#"Stdio MCP server did not answer within 5000 ms."#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
"#,
    ),
    (
        "envdup",
        r#"{"version":1,"requestId":"req-envdup","ok":true,"operation":"Initialize","transportMode":"Stdio","result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"stub","version":"0.1"},"capabilities":{"tools":{}},"zeta":1,"alpha":2},"durationMs":0}"#,
        true,
        Some(0),
        None,
        r#"A=2
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
"#,
    ),
];

/// Node's envelope and error for more HTTP scenarios, and the requests the
/// server saw, as `NODE_HTTP` has them.
const NODE_HTTP_MORE: &[(&str, &str, Option<&str>, &[&str])] = &[
    (
        "bareInit",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"Initialize","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"s"},"capabilities":{}},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ],
    ),
    (
        "noIdMessage",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"CallTool","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
        ],
    ),
    (
        "listPlain",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"ListTools","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"tools":[]},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        ],
    ),
    (
        "callEcho",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"CallTool","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"text":"short1 and [REDACTED]","flag":true,"off":false,"none":null,"big":null,"esc":"q\"b\\s\bt\tn\nf\fr\r\u0001"},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{"2":3,"10":2,"a":4,"b":1}}}"#,
        ],
    ),
    (
        "initializedRefused",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"SignInRefused","message":"The server refused the sign-in (HTTP 401).","status":401},"durationMs":0}"#,
        Some(r#"The server refused the sign-in (HTTP 401)."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-9
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ],
    ),
    (
        "initializedFails",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"ServerError","message":"The server answered with HTTP 500.","status":500},"durationMs":0}"#,
        Some(r#"The server answered with HTTP 500."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-9
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ],
    ),
    (
        "probeRefused",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"SignInRefused","message":"The server refused the sign-in (HTTP 401): who?","status":401},"durationMs":0}"#,
        Some(r#"The server refused the sign-in (HTTP 401): who?"#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"GET /mcp
accept: text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

"#,
        ],
    ),
    (
        "probePlain",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server did not answer as an MCP server: a POST of the InitializeRequest got HTTP 400, and a GET for an event stream got HTTP 404.","status":404},"durationMs":0}"#,
        Some(
            r#"The server did not answer as an MCP server: a POST of the InitializeRequest got HTTP 400, and a GET for an event stream got HTTP 404."#,
        ),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"GET /mcp
accept: text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

"#,
        ],
    ),
    (
        "sessionRestarted",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"CallTool","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"ok":true},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-1
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-1
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-2
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-2
x-key: key-value-1

{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
            r#"DELETE /mcp
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-2
x-key: key-value-1

"#,
        ],
    ),
    (
        "sessionRestartFails",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"ServerError","message":"The server answered with HTTP 500: down","status":500},"durationMs":0}"#,
        Some(r#"The server answered with HTTP 500: down"#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-1
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-1
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-2
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-2
x-key: key-value-1

{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
            r#"DELETE /mcp
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: s-2
x-key: key-value-1

"#,
        ],
    ),
    (
        "pingSlow",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Ping","transportMode":"PrivateHttp","error":{"kind":"TimedOut","message":"The server did not answer in time."},"durationMs":0}"#,
        Some(r#"The server did not answer in time."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"ping","params":{}}"#,
        ],
    ),
    (
        "callForbidden",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"SignInRefused","message":"The server refused the sign-in (HTTP 403): no","status":403},"durationMs":0}"#,
        Some(r#"The server refused the sign-in (HTTP 403): no"#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-9
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-9
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
            r#"DELETE /mcp
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-9
x-key: key-value-1

"#,
        ],
    ),
    (
        "callNotFound",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server answered with HTTP 404.","status":404},"durationMs":0}"#,
        Some(r#"The server answered with HTTP 404."#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
        ],
    ),
    (
        "sseRequests",
        r#"{"version":1,"requestId":"req-1","ok":true,"operation":"CallTool","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{"done":true},"durationMs":0}"#,
        None,
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":5,"result":{}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-5
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-5
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-5
x-key: key-value-1

{"jsonrpc":"2.0","id":6,"error":{"code":-32601,"message":"Method not found"}}"#,
            r#"DELETE /mcp
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
mcp-session-id: sess-5
x-key: key-value-1

"#,
        ],
    ),
    (
        "rpcBare",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","error":{"kind":"ServerError","message":"The server answered with an error: Unknown error"},"durationMs":0}"#,
        Some(r#"The server answered with an error: Unknown error"#),
        &[
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
mcp-protocol-version: 2025-06-18
x-key: key-value-1

{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t","arguments":{}}}"#,
        ],
    ),
    (
        "noVersion",
        r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"NotAnMcpServer","message":"The server answered the InitializeRequest without a protocol version, so it is not an MCP server OneUptime can use."},"durationMs":0}"#,
        Some(
            r#"The server answered the InitializeRequest without a protocol version, so it is not an MCP server OneUptime can use."#,
        ),
        &[r#"POST /mcp
content-type: application/json
accept: application/json, text/event-stream
user-agent: OneUptime-Runner-MCP-Proxy/1.0
authorization: Bearer tok-http-123
x-key: key-value-1

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"oneuptime-ai","version":"1.0.0"}}}"#],
    ),
];

/// Node's answers when the server or the token URL answers badly.
const NODE_PROBE_GONE: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"Unreachable","message":"The server refused the connection."},"durationMs":0}"#;
const NODE_CUT_BODY: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"Unreachable","message":"The server closed the connection."},"durationMs":0}"#;
const NODE_TOKEN_HANG: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"TokenRequestFailed","message":"The token URL could not be reached: The server did not answer in time."},"durationMs":0}"#;
const NODE_TOKEN_STALL: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"TimedOut","message":"The token URL did not answer in time."},"durationMs":0}"#;
/// Node's answer for a chain that ends at a CA nothing trusted signed
/// (describeConnectionError of Node's own TLS refusal).
const NODE_UNKNOWN_ISSUER: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"Unreachable","message":"Could not reach the server: unable to get local issuer certificate"},"durationMs":0}"#;
const NODE_SELF_SIGNED: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"Unreachable","message":"The server's TLS certificate was not accepted (DEPTH_ZERO_SELF_SIGNED_CERT)."},"durationMs":0}"#;
const NODE_TOKEN_REFUSED_BY_EGRESS: &str = r#"{"version":1,"requestId":"req-1","ok":false,"operation":"Initialize","transportMode":"PrivateHttp","error":{"kind":"AddressNotAllowed","message":"The token URL could not be reached: Private MCP server host 127.0.0.1 is not allowed: loopback address."},"durationMs":0}"#;
const NODE_VIA_PROXY: &str = r#"{"version":1,"requestId":"req-1","ok":true,"operation":"Ping","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","result":{},"durationMs":0}"#;
/// The token requests Node made: (phase, how the client authenticated).
const NODE_TOKEN_METHODS: &[&str] = &[
    "1 basic", "1 post", "1 post", "2 post", "2 basic", "2 basic",
];
/// What the outbound proxy was asked, as Node asked it.
const NODE_PROXIED: &[&str] = &[
    "POST http://10.255.255.1/mcp",
    "POST http://10.255.255.1/mcp",
    "POST http://10.255.255.1/mcp",
];

#[tokio::test]
async fn custom_headers_are_deduplicated_and_oauth_replaces_authorization_case_insensitively(
) -> TestResult {
    struct SeenMcpHeaders {
        authorization: Vec<String>,
        x_key: Vec<String>,
    }

    let seen_mcp_headers: Arc<Mutex<Vec<SeenMcpHeaders>>> = Arc::default();
    let seen_clone = Arc::clone(&seen_mcp_headers);
    let app = Router::new().fallback(move |request: Request| {
        let seen = Arc::clone(&seen_clone);
        async move {
            let (parts, body) = request.into_parts();
            let path = parts.uri.path().to_string();
            let body = axum::body::to_bytes(body, 1 << 20)
                .await
                .unwrap_or_default();
            let body_text = String::from_utf8_lossy(&body);
            if path == "/token" {
                return json_answer(
                    200,
                    r#"{"access_token":"oauth-case-tok-999","expires_in":300}"#,
                );
            }
            if path == "/mcp" {
                let all_of = |name: &str| -> Vec<String> {
                    parts
                        .headers
                        .get_all(name)
                        .iter()
                        .filter_map(|v| v.to_str().ok())
                        .map(str::to_string)
                        .collect()
                };
                seen.lock().push(SeenMcpHeaders {
                    authorization: all_of("authorization"),
                    x_key: all_of("x-key"),
                });
                let parsed: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
                let method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
                let id = parsed.get("id").cloned().unwrap_or(Value::Null);
                return match method {
                    "initialize" => json_answer(
                        200,
                        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"s","version":"1"},"capabilities":{}}}"#,
                    ),
                    "notifications/initialized" => answer(202, &[], Body::empty()),
                    "ping" => json_answer(200, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#)),
                    _ => answer(200, &[], Body::empty()),
                };
            }
            answer(404, &[], Body::empty())
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = TempDir::new()?;
    let executor = runner(tmp.path(), &[])?;
    let payload = http_with(json!({
        "operation": "Ping",
        "http": {
            "url": format!("http://127.0.0.1:{port}/mcp"),
            "allowPrivateNetwork": true,
        },
    }));

    // 1. OAuth replaces lowercase and mixed-case custom Authorization headers,
    //    and case-variant custom headers are deduplicated to a single wire header.
    let oauth_cred = json!({
        "credentialType": "McpProxyHeaders",
        "headers": {
            "authorization": "Bearer stale-lower-secret",
            "AuThOrIzAtIoN": "Bearer stale-mixed-secret",
            "X-Key": "old-key-1111",
            "x-key": "new-key-2222",
        },
        "oauth": {
            "tokenUrl": format!("http://127.0.0.1:{port}/token"),
            "clientId": "case-test-client",
            "clientSecret": "case-test-secret",
        },
    });
    let oauth_result = executor
        .execute(&job(payload.clone(), Some(oauth_cred)))
        .await;
    assert!(
        oauth_result.success,
        "oauth ping failed: {:?} {}",
        oauth_result.error_message, oauth_result.output
    );
    let captured_oauth = std::mem::take(&mut *seen_mcp_headers.lock());
    assert!(
        captured_oauth.len() >= 2,
        "expected initialize + ping requests, saw {}",
        captured_oauth.len()
    );
    for seen in &captured_oauth {
        assert_eq!(
            seen.authorization,
            vec!["Bearer oauth-case-tok-999".to_string()],
            "OAuth must strip all case variants of custom Authorization headers"
        );
        assert_eq!(
            seen.x_key,
            vec!["new-key-2222".to_string()],
            "custom headers differing only by ASCII case must be deduplicated"
        );
    }

    // 2. Without OAuth, duplicate custom Authorization and X-Key headers
    //    differing only in ASCII case are deduplicated to one wire header each.
    let custom_only_cred = json!({
        "credentialType": "McpProxyHeaders",
        "headers": {
            "Authorization": "Bearer stale-title-secret",
            "authorization": "Bearer winner-lower-secret",
            "X-Key": "first-key-1111",
            "x-key": "second-key-2222",
        },
    });
    let custom_result = executor
        .execute(&job(payload, Some(custom_only_cred)))
        .await;
    assert!(
        custom_result.success,
        "custom-header ping failed: {:?} {}",
        custom_result.error_message, custom_result.output
    );
    let captured_custom = std::mem::take(&mut *seen_mcp_headers.lock());
    assert!(
        captured_custom.len() >= 2,
        "expected initialize + ping requests, saw {}",
        captured_custom.len()
    );
    for seen in &captured_custom {
        assert_eq!(
            seen.authorization,
            vec!["Bearer winner-lower-secret".to_string()],
            "duplicate Authorization headers differing only in case must be deduplicated"
        );
        assert_eq!(
            seen.x_key,
            vec!["second-key-2222".to_string()],
            "duplicate custom headers differing only in case must be deduplicated"
        );
    }

    server.abort();
    Ok(())
}
