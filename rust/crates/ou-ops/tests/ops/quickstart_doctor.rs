//! `oneuptime doctor --quickstart`: native Rust parity with
//! `Scripts/Install/QuickstartDoctor.js` (#12818).

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use chrono::TimeZone;
use ou_ops::doctor::finding::Level;
use ou_ops::doctor::quickstart::{
    self, app_findings_of, container_findings_of, datastore_findings_of, datastores_of,
    decode_chunked, parse_http_response, products_findings_of, server_findings_of, short_of,
    DatastoreAnswers, Endpoint, HttpAnswer, ProbeError, QuickstartContext, ServerCheck,
    DOCTOR_COMMAND, WITH_SOCKET_COMMAND,
};
use ou_ops::http::Answer;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::common::{closed_port, placeholder, serve, Terminal, TestResult};

const KEY: &str = "3b9f1c7e5a2d48f6b0e9c3a7d1f5b8e2c6a4d0f9e3b7c1a5d8f2e6b0c4a9d3f7";
const HOST: &str = "oneuptime.example.com";

fn healthy_answer() -> Value {
    json!({
        "findings": [],
        "checked": ["postgres", "clickhouse", "valkey", "queue-workers"],
        "unchecked": [],
        "version": { "current": "14.0.109", "latest": "14.0.109" },
    })
}

fn broken_answer() -> Value {
    json!({
        "findings": [{
            "id": "setup-email",
            "level": "fix",
            "title": "Email",
            "sentence": "Not set up yet: OneUptime cannot send invitations.",
            "fixSentence": "Finish it on the Server Setup page.",
            "adminPath": "/admin/settings/email",
        }],
        "checked": ["postgres", "clickhouse", "valkey", "queue-workers"],
        "unchecked": [],
        "version": { "current": "14.0.109" },
    })
}

struct MockStack {
    app_port: u16,
    postgres_port: u16,
    valkey_port: u16,
    clickhouse_port: u16,
    closed: u16,
    ready_status: Arc<Mutex<StatusCode>>,
    answer: Arc<Mutex<Value>>,
    presented_keys: Arc<Mutex<Vec<String>>>,
    post_count: Arc<Mutex<usize>>,
}

impl MockStack {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let ready_status = Arc::new(Mutex::new(StatusCode::OK));
        let answer = Arc::new(Mutex::new(healthy_answer()));
        let presented_keys: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let post_count: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));

        let rs = Arc::clone(&ready_status);
        let ans = Arc::clone(&answer);
        let pk = Arc::clone(&presented_keys);
        let pc = Arc::clone(&post_count);

        let app_router = Router::new()
            .route(
                "/status/ready",
                get(move || {
                    let rs = Arc::clone(&rs);
                    async move {
                        let status = rs.lock().map_or(StatusCode::OK, |g| *g);
                        let body = if status == StatusCode::OK {
                            "ok"
                        } else {
                            "PostgreSQL is not ready"
                        };
                        (status, body)
                    }
                }),
            )
            .route(
                "/api/admin/health/doctor",
                post(move |headers: HeaderMap| {
                    let ans = Arc::clone(&ans);
                    let pk = Arc::clone(&pk);
                    let pc = Arc::clone(&pc);
                    async move {
                        if let Ok(mut count) = pc.lock() {
                            *count += 1;
                        }
                        if let Some(key) = headers.get("clusterkey").and_then(|v| v.to_str().ok()) {
                            if let Ok(mut keys) = pk.lock() {
                                keys.push(key.to_string());
                            }
                        }
                        let payload = ans.lock().map_or_else(|_| healthy_answer(), |g| g.clone());
                        (StatusCode::OK, axum::Json(payload))
                    }
                }),
            );
        let app_port = serve(app_router).await?.port();

        // PostgreSQL stand-in: accepts TCP connections and keeps them open briefly.
        let pg_listener = TcpListener::bind("127.0.0.1:0").await?;
        let postgres_port = pg_listener.local_addr()?.port();
        tokio::spawn(async move { while let Ok((_stream, _)) = pg_listener.accept().await {} });

        // Valkey stand-in: reads PING and answers +PONG.
        let vk_listener = TcpListener::bind("127.0.0.1:0").await?;
        let valkey_port = vk_listener.local_addr()?.port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = vk_listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    if stream.read(&mut buf).await.is_ok() {
                        let _ = stream.write_all(b"+PONG\r\n").await;
                    }
                });
            }
        });

        // ClickHouse stand-in: answers GET /ping with 200 Ok.
        let ch_router = Router::new().route("/ping", get(|| async { "Ok.\n" }));
        let clickhouse_port = serve(ch_router).await?.port();

        let closed = closed_port().await?;

        Ok(Self {
            app_port,
            postgres_port,
            valkey_port,
            clickhouse_port,
            closed,
            ready_status,
            answer,
            presented_keys,
            post_count,
        })
    }

    fn base_env(
        &self,
        secrets_dir: &std::path::Path,
        socket: &std::path::Path,
    ) -> HashMap<String, String> {
        HashMap::from([
            ("HOST".to_string(), HOST.to_string()),
            ("HTTP_PROTOCOL".to_string(), "http".to_string()),
            ("SERVER_APP_HOSTNAME".to_string(), "127.0.0.1".to_string()),
            ("APP_PORT".to_string(), self.app_port.to_string()),
            ("DATABASE_HOST".to_string(), "127.0.0.1".to_string()),
            ("DATABASE_PORT".to_string(), self.postgres_port.to_string()),
            ("VALKEY_HOST".to_string(), "127.0.0.1".to_string()),
            ("VALKEY_PORT".to_string(), self.valkey_port.to_string()),
            ("CLICKHOUSE_HOST".to_string(), "127.0.0.1".to_string()),
            (
                "CLICKHOUSE_PORT".to_string(),
                self.clickhouse_port.to_string(),
            ),
            (
                "DOCTOR_SECRETS_FOLDER".to_string(),
                secrets_dir.display().to_string(),
            ),
            (
                "DOCTOR_DOCKER_SOCKET".to_string(),
                socket.display().to_string(),
            ),
        ])
    }
}

async fn run_qs(
    argv: &[&str],
    env_map: &HashMap<String, String>,
    hostname: &str,
) -> (i32, String, String) {
    let args: Vec<String> = argv.iter().map(|s| (*s).to_string()).collect();
    let mut terminal = Terminal::default();
    let env_fn = |key: &str| env_map.get(key).cloned();
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 14, 12, 0, 0)
        .single()
        .unwrap_or_else(chrono::Utc::now);
    let context = QuickstartContext {
        env: &env_fn,
        now,
        hostname: hostname.to_string(),
        check_timeout: Duration::from_secs(3),
        server_timeout: Duration::from_secs(5),
    };
    let code = {
        let mut console = terminal.console();
        quickstart::run(&args, &mut console, &context).await
    };
    (code, terminal.said(), terminal.warned())
}

#[tokio::test]
async fn healthy_broken_down_json_quiet_and_exit_zero_match_quickstart_doctor() -> TestResult {
    let stack = MockStack::start().await?;
    let work = tempfile::tempdir()?;
    let secrets = work.path().join("server-secrets");
    fs::create_dir(&secrets)?;
    fs::write(secrets.join("ONEUPTIME_SECRET"), KEY)?;
    let no_sock = work.path().join("no-docker.sock");
    let env = stack.base_env(&secrets, &no_sock);

    // 1. Healthy install
    let (code, stdout, stderr) = run_qs(&[], &env, "doctor-host").await;
    assert_eq!(stderr, "");
    assert_eq!(code, 0);
    assert!(stdout.starts_with(&format!("Checking this OneUptime at {HOST}:\n")));
    assert!(stdout.contains(&format!(
        "  ✓ PostgreSQL answers at 127.0.0.1:{}.",
        stack.postgres_port
    )));
    assert!(stdout.contains(&format!(
        "  ✓ Valkey answers at 127.0.0.1:{}.",
        stack.valkey_port
    )));
    assert!(stdout.contains(&format!(
        "  ✓ ClickHouse answers at 127.0.0.1:{}.",
        stack.clickhouse_port
    )));
    assert!(stdout.contains(&format!(
        "  ✓ The app is ready at 127.0.0.1:{}.",
        stack.app_port
    )));
    assert!(stdout.contains(
        "  ✓ PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up."
    ));
    assert!(stdout.contains("  ✓ OneUptime 14.0.109, the latest release."));
    assert!(stdout
        .contains("  • The containers' states were not read: this doctor has no Docker socket."));
    assert!(stdout.contains(WITH_SOCKET_COMMAND));
    assert_eq!(
        stdout.trim_end().lines().last(),
        Some("Everything looks right.")
    );
    assert_eq!(
        stack
            .presented_keys
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.clone()),
        vec![KEY.to_string()]
    );

    // --quiet when healthy produces nothing
    let (qcode, qout, qerr) = run_qs(&["--quiet"], &env, "doctor-host").await;
    assert_eq!((qcode, qout.as_str(), qerr.as_str()), (0, "", ""));

    // 2. Broken install (server returns fix finding)
    if let Ok(mut ans) = stack.answer.lock() {
        *ans = broken_answer();
    }
    let (code, stdout, _) = run_qs(&[], &env, "doctor-host").await;
    assert_eq!(code, 1);
    assert!(stdout.contains(
        "  ✗ Email: Not set up yet: OneUptime cannot send invitations.\n      Fix: Set it up at http://oneuptime.example.com/admin/settings/email"
    ));
    assert!(stdout.contains("\n1 thing to fix.\n"));
    assert!(stdout.contains(
        "The Docker Compose guide has more: https://oneuptime.com/docs/installation/docker-compose"
    ));

    // --json report matches DoctorReport.schema.json contract
    let (jcode, jout, _) = run_qs(&["--json"], &env, "doctor-host").await;
    assert_eq!(jcode, 1);
    let report: Value = serde_json::from_str(&jout)?;
    assert_eq!(report["schemaVersion"], 1);
    assert_eq!(report["tool"], "quickstart-doctor");
    assert_eq!(report["version"], "14.0.109");
    assert_eq!(report["exitCode"], 1);
    assert_eq!(report["summary"], "1 thing to fix.");
    assert_eq!(report["target"]["kind"], "docker-compose-quickstart");
    assert_eq!(report["target"]["host"], HOST);
    assert!(report["target"]["folder"].is_null());
    assert_eq!(report["findings"][0]["id"], "setup-email");
    assert_eq!(report["findings"][0]["source"], "server");
    assert_eq!(report["findings"][0]["level"], "fix");

    // --quiet when broken prints only attention lines
    let (qcode, qout, _) = run_qs(&["--quiet"], &env, "doctor-host").await;
    assert_eq!(qcode, 1);
    assert!(qout.starts_with("What needs attention on this server:\n"));
    assert!(qout.contains("  ✗ Email: Not set up yet: OneUptime cannot send invitations."));
    assert!(qout.ends_with("\n1 thing to fix.\n"));

    // --exit-zero exits 0 even when broken
    let (zcode, zout, _) = run_qs(&["--exit-zero"], &env, "doctor-host").await;
    assert_eq!(zcode, 0);
    assert!(zout.contains("1 thing to fix."));

    // 3. PostgreSQL stopped + app HTTP 503: server still asked
    if let Ok(mut rs) = stack.ready_status.lock() {
        *rs = StatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(mut ans) = stack.answer.lock() {
        *ans = json!({
            "findings": [{
                "id": "postgres-not-answering",
                "level": "fix",
                "title": "PostgreSQL",
                "sentence": "Does not answer, so nothing can be read or saved.",
                "fixSentence": "Start PostgreSQL.",
            }],
            "checked": ["clickhouse", "valkey"],
            "unchecked": [],
        });
    }
    let mut pg_down_env = env.clone();
    pg_down_env.insert("DATABASE_PORT".to_string(), stack.closed.to_string());
    let (code, stdout, _) = run_qs(&[], &pg_down_env, "doctor-host").await;
    assert_eq!(code, 1);
    assert!(stdout.contains(&format!(
        "  ✗ PostgreSQL does not answer at 127.0.0.1:{} (nothing listens on port {}), so OneUptime can neither read nor save anything.",
        stack.closed, stack.closed
    )));
    assert!(stdout.contains(&format!(
        "  ✗ The app answers at 127.0.0.1:{}, but is not ready (HTTP 503: PostgreSQL is not ready).",
        stack.app_port
    )));
    assert!(stdout.contains("  ✗ PostgreSQL: Does not answer, so nothing can be read or saved."));
    assert!(stdout.contains("\n3 things to fix.\n"));

    // 4. App down: does not POST to server
    if let Ok(mut count) = stack.post_count.lock() {
        *count = 0;
    }
    let mut app_down_env = env.clone();
    app_down_env.insert("APP_PORT".to_string(), stack.closed.to_string());
    let (code, stdout, _) = run_qs(&[], &app_down_env, "doctor-host").await;
    assert_eq!(code, 1);
    assert!(stdout.contains(&format!(
        "  ✗ The app does not answer at 127.0.0.1:{} (nothing listens on port {}), so nobody can use OneUptime.",
        stack.closed, stack.closed
    )));
    assert_eq!(stack.post_count.lock().map_or(99, |g| *g), 0);

    Ok(())
}

#[tokio::test]
async fn cluster_key_handling_preserves_spaces_and_refuses_shipped_keys() -> TestResult {
    let stack = MockStack::start().await?;
    let work = tempfile::tempdir()?;
    let secrets = work.path().join("server-secrets");
    fs::create_dir(&secrets)?;
    let no_sock = work.path().join("no-docker.sock");
    let env = stack.base_env(&secrets, &no_sock);

    // Key with spaces and URI-reserved characters, trailing newline stripped only
    let special_key = "  p@ss/w0rd?&=+%#;: with spaces  ";
    fs::write(secrets.join("ONEUPTIME_SECRET"), format!("{special_key}\n"))?;
    let (code, _, _) = run_qs(&[], &env, "doctor-host").await;
    assert_eq!(code, 0);
    let expected_encoded = ou_http_kit::cluster_key::encode_cluster_key_header_value(special_key)?;
    assert_eq!(
        stack
            .presented_keys
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.clone()),
        vec![expected_encoded]
    );

    // Missing, shipped placeholder, and "secret" keys are never presented
    for bad in [
        None,
        Some(format!("{}-to-random-value", placeholder())),
        Some("secret".to_string()),
    ] {
        if let Ok(mut count) = stack.post_count.lock() {
            *count = 0;
        }
        let key_path = secrets.join("ONEUPTIME_SECRET");
        match bad {
            None => {
                let _ = fs::remove_file(&key_path);
            }
            Some(val) => fs::write(&key_path, val)?,
        }
        let (code, stdout, _) = run_qs(&[], &env, "doctor-host").await;
        assert_eq!(code, 0);
        assert_eq!(stack.post_count.lock().map_or(99, |g| *g), 0);
        assert!(stdout.contains(
            "  ! The cluster key is not in the server-secrets volume, or is a value OneUptime ships, so the doctor did not ask OneUptime how it is."
        ));
    }

    Ok(())
}

#[tokio::test]
async fn help_and_unknown_options_match_quickstart_doctor() -> TestResult {
    let empty = HashMap::new();
    let (hcode, hout, _) = run_qs(&["--help"], &empty, "doctor-host").await;
    assert_eq!(hcode, 0);
    assert!(hout.contains(&format!("  {DOCTOR_COMMAND}  ")));
    assert!(hout.contains(&format!("  {DOCTOR_COMMAND} --json  ")));
    assert!(hout.contains(&format!("  {WITH_SOCKET_COMMAND}\n")));

    let (ecode, eout, _) = run_qs(&["--fix"], &empty, "doctor-host").await;
    assert_eq!(ecode, 2);
    assert_eq!(
        eout,
        format!(
            "--fix is not an option of the quickstart's doctor. Run {DOCTOR_COMMAND} --help for its options.\n"
        )
    );

    let (jcode, jout, _) = run_qs(&["--json", "--fix"], &empty, "doctor-host").await;
    assert_eq!(jcode, 2);
    let report: Value = serde_json::from_str(&jout)?;
    assert_eq!(report["exitCode"], 2);
    assert_eq!(report["findings"][0]["id"], "doctor-option-invalid");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn docker_unix_socket_reads_project_containers_including_chunked_encoding() -> TestResult {
    let stack = MockStack::start().await?;
    let work = tempfile::tempdir()?;
    let secrets = work.path().join("server-secrets");
    fs::create_dir(&secrets)?;
    fs::write(secrets.join("ONEUPTIME_SECRET"), KEY)?;

    let sock_path = work.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&sock_path)?;
    let asked_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let containers_payload: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!([
        {
            "State": "exited",
            "Status": "Exited (0) 10 minutes ago",
            "Labels": {
                "com.docker.compose.project": "oneuptime",
                "com.docker.compose.service": "init-secrets",
            }
        },
        {
            "State": "running",
            "Status": "Up 5 minutes (healthy)",
            "Labels": {
                "com.docker.compose.project": "oneuptime",
                "com.docker.compose.service": "app",
            }
        },
        {
            "State": "exited",
            "Status": "Exited (0) 2 minutes ago",
            "Labels": {
                "com.docker.compose.project": "oneuptime",
                "com.docker.compose.service": "postgres",
            }
        },
        {
            "State": "running",
            "Status": "Up 1 second",
            "Labels": {
                "com.docker.compose.project": "oneuptime",
                "com.docker.compose.service": "doctor",
                "com.docker.compose.oneoff": "True",
            }
        }
    ])));

    let asked_clone = Arc::clone(&asked_paths);
    let payload_clone = Arc::clone(&containers_payload);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let asked_clone = Arc::clone(&asked_clone);
            let payload_clone = Arc::clone(&payload_clone);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                if let Ok(mut guard) = asked_clone.lock() {
                    guard.push(path.clone());
                }
                let body = if path.starts_with("/containers/json?") {
                    payload_clone
                        .lock()
                        .map_or_else(|_| "[]".to_string(), |g| g.to_string())
                } else {
                    json!({
                        "Config": { "Labels": { "com.docker.compose.project": "oneuptime" } }
                    })
                    .to_string()
                };
                // Respond using chunked transfer encoding to exercise chunk decoding too.
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let env = stack.base_env(&secrets, &sock_path);
    let (code, stdout, _) = run_qs(&[], &env, "my-doctor-container").await;
    assert_eq!(code, 1);
    assert!(stdout.contains(
        "  ✗ postgres is not running (Exited (0) 2 minutes ago).\n      Fix: Start it with docker compose -f compose.quickstart.yml up -d, and read why it stopped: docker compose -f compose.quickstart.yml logs postgres --tail=100"
    ));
    assert!(!stdout.contains("containers' states were not read"));
    assert!(!stdout.contains("doctor is not running"));

    let paths = asked_paths
        .lock()
        .map_or_else(|_| Vec::new(), |g| g.clone());
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0], "/containers/my-doctor-container/json");
    assert!(paths[1].starts_with("/containers/json?all=1&filters="));

    // All containers running -> ok
    if let Ok(mut guard) = containers_payload.lock() {
        *guard = json!([
            {
                "State": "exited",
                "Status": "Exited (0) 10 minutes ago",
                "Labels": {
                    "com.docker.compose.project": "oneuptime",
                    "com.docker.compose.service": "init-secrets",
                }
            },
            {
                "State": "running",
                "Status": "Up 5 minutes (healthy)",
                "Labels": {
                    "com.docker.compose.project": "oneuptime",
                    "com.docker.compose.service": "app",
                }
            },
            {
                "State": "running",
                "Status": "Up 5 minutes (healthy)",
                "Labels": {
                    "com.docker.compose.project": "oneuptime",
                    "com.docker.compose.service": "postgres",
                }
            }
        ]);
    }
    let (code, stdout, _) = run_qs(&[], &env, "my-doctor-container").await;
    assert_eq!(code, 0);
    assert!(stdout.contains("  ✓ Every container runs: app, postgres."));
    Ok(())
}

/// `compose.quickstart.yml` starts no Valkey and leaves `VALKEY_HOST` empty (#17617).
#[tokio::test]
async fn an_install_without_valkey_is_healthy() -> TestResult {
    let stack = MockStack::start().await?;
    if let Ok(mut answer) = stack.answer.lock() {
        *answer = json!({
            "findings": [],
            "checked": ["postgres", "clickhouse", "queue-workers"],
            "unchecked": [],
            "valkey": { "configured": false },
            "version": { "current": "18.8.0", "latest": "18.8.0" },
        });
    }
    let work = tempfile::tempdir()?;
    let secrets = work.path().join("server-secrets");
    fs::create_dir(&secrets)?;
    fs::write(secrets.join("ONEUPTIME_SECRET"), KEY)?;
    let mut env = stack.base_env(&secrets, &work.path().join("no-docker.sock"));
    env.insert("VALKEY_HOST".to_string(), String::new());
    env.insert("REDIS_HOST".to_string(), String::new());

    let (code, stdout, _) = run_qs(&[], &env, "doctor-host").await;
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.contains("  ✓ OneUptime runs without Valkey and keeps its cache itself.\n"));
    assert!(stdout.contains("  ✓ PostgreSQL and ClickHouse answer, migrations are complete"));
    assert!(stdout.ends_with("\nEverything looks right.\n"), "{stdout}");
    assert_eq!(stdout.matches("Valkey").count(), 1, "{stdout}");

    let (code, stdout, _) = run_qs(&["--json"], &env, "doctor-host").await;
    assert_eq!(code, 0);
    let report: Value = serde_json::from_str(&stdout)?;
    let of_valkey: Vec<&Value> = report["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|finding| finding["component"] == "valkey")
        .collect();
    assert_eq!(of_valkey.len(), 1, "{stdout}");
    assert_eq!(of_valkey[0]["level"], "ok");

    let (code, stdout, _) = run_qs(&["--quiet"], &env, "doctor-host").await;
    assert_eq!((code, stdout.as_str()), (0, ""));

    // The name from before 18 still says where a Valkey is.
    env.insert("REDIS_HOST".to_string(), "127.0.0.1".to_string());
    let (code, stdout, _) = run_qs(&[], &env, "doctor-host").await;
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.contains(&format!(
        "  ✓ Valkey answers at 127.0.0.1:{}.",
        stack.valkey_port
    )));
    Ok(())
}

#[test]
fn pure_helpers_match_quickstart_doctor_wording() -> TestResult {
    // Default datastores and .env overrides
    let none = |_: &str| None;
    let defaults = datastores_of(&none);
    assert_eq!(
        defaults.postgres,
        Endpoint {
            host: "postgres".to_string(),
            port: 5432
        }
    );
    assert_eq!(defaults.valkey, None);
    assert_eq!(
        defaults.clickhouse,
        Endpoint {
            host: "clickhouse".to_string(),
            port: 8123
        }
    );

    // ENOTFOUND, external host ETIMEDOUT, ClickHouse non-200
    let custom_env = |k: &str| match k {
        "VALKEY_HOST" => Some("cache.internal".to_string()),
        _ => None,
    };
    let custom = datastores_of(&custom_env);
    let findings = datastore_findings_of(
        &custom,
        &DatastoreAnswers {
            postgres: Err(ProbeError::with_code("ENOTFOUND", "not found")),
            valkey: Some(Err(ProbeError::with_code("ETIMEDOUT", "timed out"))),
            clickhouse: Ok(HttpAnswer {
                status: 503,
                body: String::new(),
            }),
        },
    );
    assert_eq!(findings[0].id.as_deref(), Some("postgres"));
    assert!(findings[0]
        .message
        .contains("the name postgres does not resolve here"));
    assert_eq!(
        findings[1].fix.as_deref(),
        Some("Check that it runs at cache.internal:6379, as VALKEY_HOST in .env says, and that this server reaches it.")
    );
    assert_eq!(
        findings[2].message,
        "ClickHouse answers its /ping at clickhouse:8123 with HTTP 503, not 200."
    );

    // App findings & short_of truncation
    let long_body = "x".repeat(150);
    assert_eq!(short_of(&long_body).len(), 120);
    assert!(short_of(&long_body).ends_with("..."));
    let app_not_ready = app_findings_of(
        &Endpoint {
            host: "app".to_string(),
            port: 3002,
        },
        &Ok(HttpAnswer {
            status: 503,
            body: "still starting".to_string(),
        }),
    );
    assert_eq!(app_not_ready[0].id.as_deref(), Some("app-not-ready"));

    // Server words never mention npm / config.env / kubectl / helm
    for check in [
        ServerCheck::KeyMissing,
        ServerCheck::Asked(Err("ETIMEDOUT".to_string())),
        ServerCheck::Asked(Err("ECONNREFUSED".to_string())),
        ServerCheck::Asked(Ok(Answer {
            status: 404,
            body: String::new(),
            json: None,
        })),
        ServerCheck::Asked(Ok(Answer {
            status: 401,
            body: String::new(),
            json: None,
        })),
        ServerCheck::Asked(Ok(Answer {
            status: 500,
            body: String::new(),
            json: None,
        })),
    ] {
        let entries = server_findings_of(&check, None);
        assert_eq!(entries.len(), 1);
        let fix = entries[0].fix.as_deref().unwrap_or_default();
        assert!(fix.contains("docker compose -f compose.quickstart.yml"));
        assert!(!fix.contains("npm "));
        assert!(!fix.contains("config.env"));
        assert!(!fix.contains("kubectl"));
        assert!(!fix.contains("helm"));
    }

    // Timeout uses 20 seconds (quickstart deadline, not npm run doctor's 10s)
    let timeout_finding =
        server_findings_of(&ServerCheck::Asked(Err("ETIMEDOUT".to_string())), None);
    assert!(timeout_finding[0].message.contains("within 20 seconds"));

    // Products switched off in quickstart words (.env)
    let prod_resp = ServerCheck::Asked(Ok(Answer {
        status: 200,
        body: String::new(),
        json: Some(json!({
            "products": {
                "source": "env",
                "onCount": 4,
                "switchableCount": 12,
                "switchedOff": [{"title": "Logs"}, {"title": "Traces"}],
                "unknownNames": ["bogus"],
                "isTelemetryIngestionStopped": false,
                "offByIngestion": [],
                "shouldSuggestStoppingIngestion": true,
            }
        })),
    }));
    let prod_findings =
        products_findings_of(Some(&prod_resp), Some("http://oneuptime.example.com"));
    assert_eq!(prod_findings.len(), 3);
    assert!(prod_findings[0].message.contains("SERVER_PRODUCTS in .env"));
    assert_eq!(prod_findings[1].level, Level::Warn);
    assert!(prod_findings[2]
        .message
        .contains("DISABLE_TELEMETRY_INGESTION=true in .env"));

    // Container states
    let c_findings = container_findings_of(&[
        json!({"State": "exited", "Status": "Exited (1) 1 minute ago", "Labels": {"com.docker.compose.service": "init-secrets"}}),
        json!({"State": "restarting", "Status": "Restarting (1) 5 seconds ago", "Labels": {"com.docker.compose.service": "app"}}),
        json!({"State": "running", "Status": "Up 2 minutes (unhealthy)", "Labels": {"com.docker.compose.service": "ingress"}}),
        json!({"State": "running", "Status": "Up 20 seconds (health: starting)", "Labels": {"com.docker.compose.service": "probe-1"}}),
    ]);
    let ids: Vec<Option<&str>> = c_findings.iter().map(|f| f.id.as_deref()).collect();
    assert_eq!(
        ids,
        vec![
            Some("init-secrets-failed"),
            Some("service-restarting"),
            Some("service-unhealthy"),
            Some("service-starting"),
        ]
    );
    assert_eq!(
        container_findings_of(&[])[0].id.as_deref(),
        Some("service-no-container")
    );

    // Chunked & plain HTTP response parsing
    assert_eq!(
        decode_chunked(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n", 1024)?,
        b"hello world"
    );
    let plain = parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]")?;
    assert_eq!(plain.status, 200);
    assert_eq!(plain.body, "[]");
    Ok(())
}
