//! `oneuptime backup-check-in`, held to what `node scripts/backup-check-in.js`
//! says and sends in the same cases (each expected line is the script's).

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::routing::any;
use chrono::{Local, TimeZone};
use ou_ops::backup_check_in::{api_server_url, check_in, fs_error_text, iso_of, time_of, USAGE};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::common::{closed_port, TestResult};

const BOUND: Duration = Duration::from_secs(60);
const KEY: &str = concat!("a-long-random", "-value-0123456789");
const CLUSTER: &str = "oneuptime-postgresql-cnpg";
const TOLD: &str = "The Backups item of the Admin Dashboard's Server Setup page shows it.";

/// A request a fake server took.
#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    uri: String,
    headers: HeaderMap,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }
}

type Answerer = Box<dyn Fn(&Seen) -> (u16, String) + Send>;

/// A server that keeps each request and answers as `answer` says.
#[derive(Clone)]
struct Fake {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    answer: Arc<Mutex<Answerer>>,
}

impl Fake {
    async fn start() -> Result<Self, std::io::Error> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer: Arc<Mutex<Answerer>> =
            Arc::new(Mutex::new(Box::new(|_: &Seen| (200, "{}".to_string()))));
        let (kept, answering) = (seen.clone(), answer.clone());
        let handler = move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
            let (kept, answering) = (kept.clone(), answering.clone());
            async move {
                let request = Seen {
                    method,
                    uri: uri.to_string(),
                    headers,
                    body,
                };
                let (status, body) = answering
                    .lock()
                    .map_or((500, String::new()), |answer| answer(&request));
                if let Ok(mut kept) = kept.lock() {
                    kept.push(request);
                }
                (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT),
                    body,
                )
            }
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, axum::Router::new().fallback(any(handler))).await;
        });
        Ok(Self { port, seen, answer })
    }

    fn answer(&self, answer: impl Fn(&Seen) -> (u16, String) + Send + 'static) {
        if let Ok(mut answering) = self.answer.lock() {
            *answering = Box::new(answer);
        }
    }

    fn answer_with(&self, status: u16, body: &str) {
        let body = body.to_string();
        self.answer(move |_| (status, body.clone()));
    }

    fn taken(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .map(|mut seen| seen.drain(..).collect())
            .unwrap_or_default()
    }
}

/// `oneuptime backup-check-in <words>` with these settings alone: its exit code and what it said.
async fn run(
    words: &[&str],
    vars: &[(&str, &str)],
) -> Result<(i32, String), Box<dyn std::error::Error>> {
    run_within(words, vars, Duration::from_secs(10)).await
}

async fn run_within(
    words: &[&str],
    vars: &[(&str, &str)],
    timeout: Duration,
) -> Result<(i32, String), Box<dyn std::error::Error>> {
    let words: Vec<String> = words.iter().map(ToString::to_string).collect();
    let vars: HashMap<String, String> = vars
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    let env = |key: &str| vars.get(key).cloned();
    let mut out = Vec::new();
    let code = tokio::time::timeout(BOUND, check_in(&words, &env, timeout, &mut out)).await?;
    Ok((code, String::from_utf8(out)?))
}

fn line(text: &str) -> String {
    format!("{text}\n")
}

#[tokio::test]
async fn what_it_is_told_is_read_as_the_script_reads_it() -> TestResult {
    for words in [
        &[][..],
        &["--help"],
        &["succeeded", "--size", "3"],
        &["told"],
    ] {
        assert_eq!(run(words, &[]).await?, (1, line(USAGE)));
    }
    assert!(USAGE.starts_with("Say how the backup went: oneuptime backup-check-in succeeded, or failed, once it has finished."));
    assert_eq!(
        run(&["succeeded", "--finished-at", "nope"], &[]).await?,
        (1, line("--finished-at takes the time the backup finished, such as 2026-12-04T03:00:00Z, not \"nope\"."))
    );
    assert_eq!(
        run(&["failed", "--finished-at"], &[]).await?,
        (1, line("--finished-at takes the time the backup finished, such as 2026-12-04T03:00:00Z, not \"\"."))
    );
    assert_eq!(
        run(&["succeeded", "--size-bytes=1.5"], &[]).await?,
        (
            1,
            line(
                "--size-bytes takes the size of the backup in bytes, a whole number, not \"1.5\"."
            )
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_key_oneuptime_ships_is_never_sent() -> TestResult {
    let app = Fake::start().await?;
    let port = app.port.to_string();
    let to_app = [
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", port.as_str()),
    ];
    let shipped_env = "OneUptime was not told that a backup succeeded: the cluster key this pod holds (oneuptimeSecret) is empty or a value OneUptime ships, and OneUptime refuses that from every caller. Set oneuptimeSecret to a long random value, or leave it empty for the chart to make one, and run helm upgrade.";
    assert_eq!(run(&["succeeded"], &to_app).await?, (1, line(shipped_env)));
    let with_secret = [to_app[0], to_app[1], ("ONEUPTIME_SECRET", "secret")];
    assert_eq!(
        run(&["succeeded"], &with_secret).await?,
        (1, line(shipped_env))
    );
    let folder = tempfile::tempdir()?;
    let missing = folder.path().join("nope").join("key");
    let missing = missing.to_string_lossy();
    let with_missing = [to_app[0], to_app[1], ("ONEUPTIME_SECRET_FILE", &*missing)];
    assert_eq!(
        run(&["succeeded"], &with_missing).await?,
        (1, line(&format!("OneUptime was not told that a backup succeeded: the cluster key's file, {missing} (ONEUPTIME_SECRET_FILE), could not be read (ENOENT: no such file or directory, open '{missing}'). Check that the top-level extraVolumeMounts that hold that path put it there in this pod, readable by the user OneUptime runs as.")))
    );
    let directory = folder.path().to_string_lossy();
    let with_directory = [to_app[0], to_app[1], ("ONEUPTIME_SECRET_FILE", &*directory)];
    assert_eq!(
        run(&["succeeded"], &with_directory).await?,
        (1, line(&format!("OneUptime was not told that a backup succeeded: the cluster key's file, {directory} (ONEUPTIME_SECRET_FILE), could not be read (EISDIR: illegal operation on a directory, read). Check that the top-level extraVolumeMounts that hold that path put it there in this pod, readable by the user OneUptime runs as.")))
    );
    let shipped = folder.path().join("shipped");
    std::fs::write(&shipped, "  please-change-this-value\n")?;
    let shipped = shipped.to_string_lossy();
    let with_shipped = [
        to_app[0],
        to_app[1],
        ("ONEUPTIME_SECRET_FILE", &*shipped),
        ("ONEUPTIME_SECRET", KEY),
    ];
    assert_eq!(
        run(&["succeeded"], &with_shipped).await?,
        (1, line(&format!("OneUptime was not told that a backup succeeded: the cluster key in {shipped} (ONEUPTIME_SECRET_FILE) is empty or a value OneUptime ships, and OneUptime refuses that from every caller. Put a long random value where that file comes from, such as your secret store, then restart OneUptime's pods, which read it only as they start: kubectl rollout restart deployment.")))
    );
    assert!(app.taken().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_app_is_told_with_the_key_and_its_answer_is_said() -> TestResult {
    let app = Fake::start().await?;
    let port = app.port.to_string();
    let vars = [
        ("ONEUPTIME_SECRET", KEY),
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", port.as_str()),
    ];
    let told = run(
        &[
            "succeeded",
            "--finished-at=2026-12-04T03:00:00+02:00",
            "--size-bytes",
            "1234",
        ],
        &vars,
    )
    .await?;
    assert_eq!(
        told,
        (
            0,
            line(&format!(
                "OneUptime was told that a backup succeeded at 2026-12-04T01:00:00.000Z. {TOLD}"
            ))
        )
    );
    let told = run(&["failed", "--finished-at", "2026-12-04"], &vars).await?;
    assert_eq!(
        told,
        (
            0,
            line(&format!(
                "OneUptime was told that a backup failed at 2026-12-04T00:00:00.000Z. {TOLD}"
            ))
        )
    );
    let told = run(
        &[
            "failed",
            "--finished-at",
            "2026-12-04 03:00:00Z",
            "--size-bytes",
            "99999999999999999999",
        ],
        &vars,
    )
    .await?;
    assert_eq!(
        told,
        (
            0,
            line(&format!(
                "OneUptime was told that a backup failed at 2026-12-04T03:00:00.000Z. {TOLD}"
            ))
        )
    );
    let seen = app.taken();
    assert_eq!(seen.len(), 3);
    for request in &seen {
        assert_eq!(
            (&request.method, request.uri.as_str()),
            (&Method::POST, "/api/admin/health/backup-run")
        );
        assert_eq!(request.header("host"), format!("127.0.0.1:{port}"));
        assert_eq!(request.header("content-type"), "application/json");
        assert_eq!(
            request.header(ou_http_kit::cluster_key::CLUSTER_KEY_HEADER),
            KEY
        );
    }
    let bodies: Vec<Value> = seen
        .iter()
        .map(|request| serde_json::from_str(&request.body))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        bodies[0],
        json!({"succeeded": true, "finishedAt": "2026-12-04T01:00:00.000Z", "sizeInBytes": 1234, "source": "kubernetes"})
    );
    assert_eq!(
        bodies[1],
        json!({"succeeded": false, "finishedAt": "2026-12-04T00:00:00.000Z", "source": "kubernetes"})
    );
    assert_eq!(bodies[2]["sizeInBytes"].as_f64(), Some(1e20));
    // The file's key wins over ONEUPTIME_SECRET, read without the spaces around it and URI-encoded.
    let folder = tempfile::tempdir()?;
    let key_file = folder.path().join("key");
    std::fs::write(&key_file, "\n a key/with+odd=chars \n")?;
    let key_file = key_file.to_string_lossy().into_owned();
    let padded = format!(" {key_file} ");
    let with_file = [
        vars[1],
        vars[2],
        ("ONEUPTIME_SECRET_FILE", padded.as_str()),
        ("ONEUPTIME_SECRET", "ignored"),
    ];
    assert_eq!(
        run(&["succeeded"], &with_file).await?,
        (
            0,
            line(&format!(
                "OneUptime was told that a backup succeeded. {TOLD}"
            ))
        )
    );
    let seen = app.taken();
    assert_eq!(
        seen[0].header(ou_http_kit::cluster_key::CLUSTER_KEY_HEADER),
        "a%20key%2Fwith%2Bodd%3Dchars"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen[0].body)?,
        json!({"succeeded": true, "source": "kubernetes"})
    );
    // A refusal, by the key's source; anything else is not being told.
    app.answer_with(403, "{\"message\":\"Invalid cluster key\"}");
    assert_eq!(
        run(&["succeeded"], &vars).await?,
        (1, line("OneUptime did not take being told that a backup succeeded (HTTP 403: Invalid cluster key). A key it refuses means this pod and the app's read different values of oneuptimeSecret: see that they read the same Secret."))
    );
    assert_eq!(
        run(&["succeeded"], &with_file).await?,
        (1, line(&format!("OneUptime did not take being told that a backup succeeded (HTTP 403: Invalid cluster key). A key it refuses, read from {key_file} (ONEUPTIME_SECRET_FILE) as the app's pods read it, means the file holds another key than when they started: restart them, so that each reads it again (kubectl rollout restart deployment).")))
    );
    let url = format!("http://127.0.0.1:{port}/api/admin/health/backup-run");
    for (status, body, said) in [
        (500, "not json", "HTTP 500"),
        (201, "{\"message\":7}", "HTTP 201"),
        (302, "", "HTTP 302"),
    ] {
        app.answer_with(status, body);
        assert_eq!(
            run(&["succeeded"], &vars).await?,
            (1, line(&format!("OneUptime could not be told that a backup succeeded, at {url} ({said}). See that the app's pods run: kubectl get pods.")))
        );
    }
    Ok(())
}

/// A server that answers every request with `status`, naming `to` as the
/// place to ask instead.
async fn redirecting_server(status: StatusCode, to: String) -> Result<u16, std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let redirect = move || {
        let to = to.clone();
        async move { (status, [(axum::http::header::LOCATION, to)], "") }
    };
    tokio::spawn(async move {
        let _ = axum::serve(listener, axum::Router::new().fallback(any(redirect))).await;
    });
    Ok(port)
}

#[tokio::test]
async fn a_redirect_is_not_followed_so_the_key_goes_nowhere_else() -> TestResult {
    // Node's http follows no redirect: the script says the status, and the
    // place the redirect names is sent nothing (run against it, 302, 307 and
    // 308 alike).
    let elsewhere = Fake::start().await?;
    let to = format!(
        "http://127.0.0.1:{}/api/admin/health/backup-run",
        elsewhere.port
    );
    for status in [
        StatusCode::FOUND,
        StatusCode::TEMPORARY_REDIRECT,
        StatusCode::PERMANENT_REDIRECT,
    ] {
        let port = redirecting_server(status, to.clone()).await?.to_string();
        let vars = [
            ("ONEUPTIME_SECRET", KEY),
            ("SERVER_APP_HOSTNAME", "127.0.0.1"),
            ("APP_PORT", port.as_str()),
        ];
        assert_eq!(
            run(&["succeeded"], &vars).await?,
            (1, line(&format!("OneUptime could not be told that a backup succeeded, at http://127.0.0.1:{port}/api/admin/health/backup-run (HTTP {}). See that the app's pods run: kubectl get pods.", status.as_u16())))
        );
    }
    assert_eq!(elsewhere.taken().len(), 0);
    Ok(())
}

/// A server that takes a request, then closes the connection without an
/// answer, or resets it.
async fn closing_server(reset: bool) -> Result<u16, std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer).await;
            if reset {
                let _ = stream.set_zero_linger();
            }
        }
    });
    Ok(port)
}

#[tokio::test]
async fn a_failed_request_is_said_in_nodes_words() -> TestResult {
    let closed = closed_port().await?.to_string();
    let could_not = |what: &str, url: &str, said: &str| {
        line(&format!("OneUptime could not be told that {what}, at {url} ({said}). See that the app's pods run: kubectl get pods."))
    };
    let refused = format!("ECONNREFUSED: connect ECONNREFUSED 127.0.0.1:{closed}");
    let url = format!("http://127.0.0.1:{closed}/api/admin/health/backup-run");
    let vars = [
        ("ONEUPTIME_SECRET", KEY),
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", closed.as_str()),
    ];
    assert_eq!(
        run(&["succeeded"], &vars).await?,
        (1, could_not("a backup succeeded", &url, &refused))
    );
    // PORT, when APP_PORT is not set; the app in this pod, when SERVER_APP_HOSTNAME is not.
    assert_eq!(
        run(
            &["failed"],
            &[("ONEUPTIME_SECRET", KEY), ("PORT", closed.as_str())]
        )
        .await?,
        (1, could_not("a backup failed", &url, &refused))
    );
    let not_found = [
        ("ONEUPTIME_SECRET", KEY),
        ("SERVER_APP_HOSTNAME", "no-such-host.invalid"),
        ("APP_PORT", "3002"),
    ];
    assert_eq!(
        run(&["succeeded"], &not_found).await?,
        (
            1,
            could_not(
                "a backup succeeded",
                "http://no-such-host.invalid:3002/api/admin/health/backup-run",
                "ENOTFOUND: getaddrinfo ENOTFOUND no-such-host.invalid"
            )
        )
    );
    // An IPv6 address is said without its brackets, and a name as the first
    // address it resolves to (where a name has more than one and each
    // refuses, Node says only "AggregateError").
    assert_eq!(
        run(
            &["succeeded"],
            &[
                ("ONEUPTIME_SECRET", KEY),
                ("SERVER_APP_HOSTNAME", "[::1]"),
                ("APP_PORT", closed.as_str())
            ]
        )
        .await?,
        (
            1,
            could_not(
                "a backup succeeded",
                &format!("http://[::1]:{closed}/api/admin/health/backup-run"),
                &format!("ECONNREFUSED: connect ECONNREFUSED ::1:{closed}")
            )
        )
    );
    let first = tokio::net::lookup_host(("localhost", closed.parse::<u16>()?))
        .await?
        .next()
        .ok_or("localhost resolves to no address")?;
    assert_eq!(
        run(
            &["succeeded"],
            &[
                ("ONEUPTIME_SECRET", KEY),
                ("SERVER_APP_HOSTNAME", "localhost"),
                ("APP_PORT", closed.as_str())
            ]
        )
        .await?,
        (
            1,
            could_not(
                "a backup succeeded",
                &format!("http://localhost:{closed}/api/admin/health/backup-run"),
                &format!("ECONNREFUSED: connect ECONNREFUSED {}:{closed}", first.ip())
            )
        )
    );
    let bad_port = [
        ("ONEUPTIME_SECRET", KEY),
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", "abc"),
    ];
    assert_eq!(
        run(&["succeeded"], &bad_port).await?,
        (
            1,
            could_not(
                "a backup succeeded",
                "http://127.0.0.1:abc/api/admin/health/backup-run",
                "ERR_INVALID_URL: Invalid URL"
            )
        )
    );
    for (reset, said) in [
        (false, "ECONNRESET: socket hang up"),
        (true, "ECONNRESET: read ECONNRESET"),
    ] {
        let port = closing_server(reset).await?.to_string();
        let vars = [
            ("ONEUPTIME_SECRET", KEY),
            ("SERVER_APP_HOSTNAME", "127.0.0.1"),
            ("APP_PORT", port.as_str()),
        ];
        let url = format!("http://127.0.0.1:{port}/api/admin/health/backup-run");
        assert_eq!(
            run(&["succeeded"], &vars).await?,
            (1, could_not("a backup succeeded", &url, said))
        );
    }
    // An app that never answers.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = silent.local_addr()?.port().to_string();
    let vars = [
        ("ONEUPTIME_SECRET", KEY),
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", port.as_str()),
    ];
    let url = format!("http://127.0.0.1:{port}/api/admin/health/backup-run");
    assert_eq!(
        run_within(&["succeeded"], &vars, Duration::from_secs(1)).await?,
        (
            1,
            could_not("a backup succeeded", &url, "no answer within 1 s")
        )
    );
    drop(silent);
    Ok(())
}

/// The settings the chart's CronJob runs with, for an API server at `api`
/// and the service account in `account`.
fn cronjob(app: &str, api: &str, account: &str) -> Vec<(&'static str, String)> {
    vec![
        ("ONEUPTIME_SECRET", KEY.to_string()),
        ("SERVER_APP_HOSTNAME", "127.0.0.1".to_string()),
        ("APP_PORT", app.to_string()),
        ("ONEUPTIME_BACKUP_REPORT_NAMESPACE", "oneuptime".to_string()),
        ("ONEUPTIME_BACKUP_REPORT_CLUSTER", CLUSTER.to_string()),
        ("ONEUPTIME_BACKUP_REPORT_API_URL", api.to_string()),
        (
            "ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR",
            account.to_string(),
        ),
    ]
}

/// `vars` with `key` set to `value` (added when absent).
fn with(
    vars: &[(&'static str, String)],
    key: &'static str,
    value: &str,
) -> Vec<(&'static str, String)> {
    let mut vars: Vec<_> = vars
        .iter()
        .filter(|(name, _)| *name != key)
        .cloned()
        .collect();
    vars.push((key, value.to_string()));
    vars
}

async fn run_cnpg(
    vars: &[(&'static str, String)],
) -> Result<(i32, String), Box<dyn std::error::Error>> {
    let vars: Vec<(&str, &str)> = vars
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    run(&["cloudnativepg"], &vars).await
}

fn backup(name: &str, cluster: &str, made: &str, status: Value) -> Value {
    json!({"metadata": {"name": name, "creationTimestamp": made}, "spec": {"cluster": {"name": cluster}}, "status": status})
}

fn list(items: &[Value], next: Option<&str>) -> (u16, String) {
    let metadata = next.map_or_else(|| json!({}), |next| json!({"continue": next}));
    (
        200,
        json!({"kind": "BackupList", "metadata": metadata, "items": items}).to_string(),
    )
}

#[tokio::test]
async fn the_newest_cloudnativepg_backup_is_told_as_the_cronjob_tells_it() -> TestResult {
    let (app, api) = (Fake::start().await?, Fake::start().await?);
    let folder = tempfile::tempdir()?;
    let account = folder.path().join("sa");
    std::fs::create_dir(&account)?;
    std::fs::write(account.join("token"), " token-123\n")?;
    std::fs::write(account.join("ca.crt"), "unused for http\n")?;
    let base = cronjob(
        &app.port.to_string(),
        &format!("http://127.0.0.1:{}//", api.port),
        &account.to_string_lossy(),
    );
    let nothing = "Nothing to tell OneUptime: ONEUPTIME_BACKUP_REPORT_NAMESPACE and ONEUPTIME_BACKUP_REPORT_CLUSTER say whose CloudNativePG backups to read, as the chart's CronJob sets them.";
    for (key, value) in [
        ("ONEUPTIME_BACKUP_REPORT_NAMESPACE", ""),
        ("ONEUPTIME_BACKUP_REPORT_NAMESPACE", "Bad_NS"),
        ("ONEUPTIME_BACKUP_REPORT_NAMESPACE", "-oneuptime"),
        ("ONEUPTIME_BACKUP_REPORT_NAMESPACE", "oneuptime-"),
        ("ONEUPTIME_BACKUP_REPORT_CLUSTER", ""),
    ] {
        assert_eq!(
            run_cnpg(&with(&base, key, value)).await?,
            (1, line(nothing))
        );
    }
    let none = folder.path().join("none");
    let no_account = with(
        &base,
        "ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR",
        &none.to_string_lossy(),
    );
    assert_eq!(
        run_cnpg(&no_account).await?,
        (1, line(&format!("Could not read the CloudNativePG backups in the namespace oneuptime (the pod has no service account token to read them with (ENOENT: no such file or directory, open '{}/token')), so OneUptime was not told about them.", none.display())))
    );
    // With no folder given, the service account every pod has mounted: none
    // here, but for a run in a pod, which this then does not ask about.
    let mounted = "/var/run/secrets/kubernetes.io/serviceaccount";
    if !std::path::Path::new(mounted).exists() {
        assert_eq!(
            run_cnpg(&with(&base, "ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR", "")).await?,
            (1, line(&format!("Could not read the CloudNativePG backups in the namespace oneuptime (the pod has no service account token to read them with (ENOENT: no such file or directory, open '{mounted}/token')), so OneUptime was not told about them.")))
        );
    }
    let could_not = |said: &str, why: &str| {
        line(&format!("Could not read the CloudNativePG backups in the namespace oneuptime ({said}), so OneUptime was not told about them.{why}"))
    };
    let role = " The CronJob's service account may get and list backups.postgresql.cnpg.io in this namespace: see that its Role and RoleBinding are there.";
    let operator = " The API server does not serve CloudNativePG's Backups: see that the CloudNativePG operator runs.";
    let forbidden = "backups.postgresql.cnpg.io is forbidden: User \"system:serviceaccount:oneuptime:x\" cannot list resource";
    api.answer_with(
        403,
        &json!({"kind": "Status", "message": forbidden}).to_string(),
    );
    assert_eq!(
        run_cnpg(&base).await?,
        (1, could_not(&format!("HTTP 403: {forbidden}"), role))
    );
    api.answer_with(401, "");
    assert_eq!(run_cnpg(&base).await?, (1, could_not("HTTP 401", role)));
    api.answer_with(404, "404 page not found");
    assert_eq!(run_cnpg(&base).await?, (1, could_not("HTTP 404", operator)));
    api.answer_with(500, "{\"message\":3}");
    assert_eq!(run_cnpg(&base).await?, (1, could_not("HTTP 500", "")));
    for not_a_list in ["{\"items\":\"no\"}", "not json"] {
        api.answer_with(200, not_a_list);
        assert_eq!(
            run_cnpg(&base).await?,
            (
                1,
                could_not("the API server's answer is not a list of Backups", "")
            )
        );
    }
    let seen = api.taken();
    assert_eq!(seen.len(), 6);
    for request in &seen {
        assert_eq!(
            (&request.method, request.uri.as_str()),
            (
                &Method::GET,
                "/apis/postgresql.cnpg.io/v1/namespaces/oneuptime/backups?limit=500"
            )
        );
        assert_eq!(request.header("authorization"), "Bearer token-123");
        assert_eq!(request.header("accept"), "application/json");
        assert_eq!(request.header("host"), format!("127.0.0.1:{}", api.port));
    }
    // Nothing to tell yet: exit 0, and nothing sent.
    api.answer(|_| {
        list(
            &[backup(
                "other-1",
                "other",
                "2026-12-04T03:00:00Z",
                json!({"phase": "completed"}),
            )],
            None,
        )
    });
    assert_eq!(
        run_cnpg(&base).await?,
        (0, line(&format!("The CloudNativePG cluster {CLUSTER} has no backup yet, so there is nothing to tell OneUptime. The next run looks again.")))
    );
    let not_yet = |name: &str, phase: &str| {
        line(&format!("The newest backup of {CLUSTER}, {name}, is {phase}, so it is not told yet. The next run tells it once it has ended."))
    };
    api.answer(|_| {
        list(
            &[
                backup(
                    "b-1",
                    CLUSTER,
                    "2026-12-04T03:00:00Z",
                    json!({"phase": "completed", "stoppedAt": "2026-12-04T03:05:00Z"}),
                ),
                backup(
                    "b-2",
                    CLUSTER,
                    "2026-12-05T03:00:00Z",
                    json!({"phase": "running"}),
                ),
            ],
            None,
        )
    });
    assert_eq!(run_cnpg(&base).await?, (0, not_yet("b-2", "running")));
    api.answer(|_| {
        list(
            &[backup("b-2", CLUSTER, "2026-12-05T03:00:00Z", json!({}))],
            None,
        )
    });
    assert_eq!(run_cnpg(&base).await?, (0, not_yet("b-2", "pending")));
    api.answer(|_| {
        list(
            &[
                backup("b-2", CLUSTER, "2026-12-05T03:00:00Z", json!({"phase": ""})),
                json!({"metadata": {}, "spec": {}}),
                Value::Null,
                json!({"spec": {"cluster": {"name": CLUSTER}}}),
            ],
            None,
        )
    });
    assert_eq!(run_cnpg(&base).await?, (0, not_yet("b-2", "pending")));
    api.answer(|_| {
        list(
            &[backup(
                "b-2",
                CLUSTER,
                "2026-12-05T03:00:00Z",
                json!({"phase": 7}),
            )],
            None,
        )
    });
    assert_eq!(run_cnpg(&base).await?, (0, not_yet("b-2", "7")));
    // Names and phases of other kinds than Kubernetes keeps, as the
    // script's String() says them.
    for (name, phase, said_name, said_phase) in [
        (json!(true), json!("running"), "true", "running"),
        (json!(["b", 7]), json!({}), "b,7", "[object Object]"),
        (
            json!([null, ["x", "y"], {}]),
            json!(false),
            ",x,y,[object Object]",
            "pending",
        ),
        (json!(false), json!([]), "(no name)", "pending"),
    ] {
        api.answer(move |_| {
            list(
                &[json!({"metadata": {"name": name, "creationTimestamp": "2026-12-05T03:00:00Z"}, "spec": {"cluster": {"name": CLUSTER}}, "status": {"phase": phase}})],
                None,
            )
        });
        assert_eq!(run_cnpg(&base).await?, (0, not_yet(said_name, said_phase)));
    }
    // Made at the same time, the one without a name is the newer, as
    // String(undefined) sorts after b-1.
    api.answer(|_| {
        list(
            &[
                backup(
                    "b-1",
                    CLUSTER,
                    "2026-12-05T03:00:00Z",
                    json!({"phase": "completed"}),
                ),
                json!({"metadata": {"creationTimestamp": "2026-12-05T03:00:00Z"}, "spec": {"cluster": {"name": CLUSTER}}, "status": {"phase": "running"}}),
            ],
            None,
        )
    });
    assert_eq!(run_cnpg(&base).await?, (0, not_yet("(no name)", "running")));
    assert!(app.taken().is_empty());
    // A page at a time, the next asked by its continue token, as
    // URLSearchParams writes it.
    api.answer(|request: &Seen| {
        if request.uri.contains("continue=page%2B2+%2F%3D") {
            list(&[backup("b-3", CLUSTER, "2026-12-06T03:00:00Z", json!({"phase": "completed", "stoppedAt": "2026-12-06T03:07:30.5Z", "startedAt": "2026-12-06T03:00:01Z"}))], None)
        } else {
            list(&[backup("b-1", CLUSTER, "2026-12-04T03:00:00Z", json!({"phase": "completed"})), backup("x", "other", "2026-12-09T03:00:00Z", json!({"phase": "failed"}))], Some("page+2 /="))
        }
    });
    let told = |what: &str| line(&format!("OneUptime was told that {what}. {TOLD}"));
    api.taken();
    assert_eq!(
        run_cnpg(&base).await?,
        (
            0,
            told(&format!(
                "the newest backup of {CLUSTER}, b-3, completed at 2026-12-06T03:07:30.500Z"
            ))
        )
    );
    let asked: Vec<String> = api.taken().into_iter().map(|request| request.uri).collect();
    assert_eq!(
        asked,
        [
            "/apis/postgresql.cnpg.io/v1/namespaces/oneuptime/backups?limit=500",
            "/apis/postgresql.cnpg.io/v1/namespaces/oneuptime/backups?limit=500&continue=page%2B2+%2F%3D",
        ]
    );
    // Dated when it stopped, else started, else made; the same time, by name.
    api.answer(|_| {
        list(
            &[backup(
                "b-4",
                CLUSTER,
                "2026-12-07T03:00:00Z",
                json!({"phase": "failed", "startedAt": "2026-12-07T03:00:02Z"}),
            )],
            None,
        )
    });
    assert_eq!(
        run_cnpg(&base).await?,
        (
            0,
            told(&format!(
                "the newest backup of {CLUSTER}, b-4, failed at 2026-12-07T03:00:02.000Z"
            ))
        )
    );
    api.answer(|_| list(&[json!({"metadata": {"name": "b-5"}, "spec": {"cluster": {"name": CLUSTER}}, "status": {"phase": "failed"}})], None));
    assert_eq!(
        run_cnpg(&base).await?,
        (
            0,
            told(&format!("the newest backup of {CLUSTER}, b-5, failed"))
        )
    );
    api.answer(|_| {
        list(
            &[
                backup(
                    "sched-20261207030000",
                    CLUSTER,
                    "2026-12-07T03:00:00Z",
                    json!({"phase": "failed"}),
                ),
                backup(
                    "sched-20261207030001",
                    CLUSTER,
                    "2026-12-07T03:00:00Z",
                    json!({"phase": "completed", "stoppedAt": "not a time"}),
                ),
            ],
            None,
        )
    });
    assert_eq!(run_cnpg(&base).await?, (0, told(&format!("the newest backup of {CLUSTER}, sched-20261207030001, completed at 2026-12-07T03:00:00.000Z"))));
    api.answer(|_| list(&[backup("b-6", CLUSTER, "2026-12-07T03:00:00Z", json!({"phase": "completed"})), json!({"metadata": {"creationTimestamp": "2026-12-08T03:00:00Z"}, "spec": {"cluster": {"name": CLUSTER}}, "status": {"phase": "completed"}})], None));
    assert_eq!(
        run_cnpg(&base).await?,
        (
            0,
            told(&format!(
                "the newest backup of {CLUSTER}, (no name), completed at 2026-12-08T03:00:00.000Z"
            ))
        )
    );
    let bodies: Vec<Value> = app
        .taken()
        .iter()
        .map(|request| serde_json::from_str(&request.body))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        bodies,
        [
            json!({"succeeded": true, "finishedAt": "2026-12-06T03:07:30.500Z", "source": "kubernetes"}),
            json!({"succeeded": false, "finishedAt": "2026-12-07T03:00:02.000Z", "source": "kubernetes"}),
            json!({"succeeded": false, "source": "kubernetes"}),
            json!({"succeeded": true, "finishedAt": "2026-12-07T03:00:00.000Z", "source": "kubernetes"}),
            json!({"succeeded": true, "finishedAt": "2026-12-08T03:00:00.000Z", "source": "kubernetes"}),
        ]
    );
    // The backups are read before the key is looked at.
    assert_eq!(
        run_cnpg(&with(&base, "ONEUPTIME_SECRET", "")).await?,
        (1, line(&format!("OneUptime was not told that the newest backup of {CLUSTER}, (no name), completed at 2026-12-08T03:00:00.000Z: the cluster key this pod holds (oneuptimeSecret) is empty or a value OneUptime ships, and OneUptime refuses that from every caller. Set oneuptimeSecret to a long random value, or leave it empty for the chart to make one, and run helm upgrade.")))
    );
    assert!(app.taken().is_empty());
    // A phase of ["completed"] is "completed" to String(), so it is told.
    api.answer(|_| {
        list(
            &[backup(
                "b-9",
                CLUSTER,
                "2026-12-05T03:00:00Z",
                json!({"phase": ["completed"], "stoppedAt": "2026-12-05T03:04:00Z"}),
            )],
            None,
        )
    });
    assert_eq!(
        run_cnpg(&base).await?,
        (
            0,
            told(&format!(
                "the newest backup of {CLUSTER}, b-9, completed at 2026-12-05T03:04:00.000Z"
            ))
        )
    );
    let told_bodies: Vec<Value> = app
        .taken()
        .iter()
        .map(|request| serde_json::from_str(&request.body))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        told_bodies,
        [
            json!({"succeeded": true, "finishedAt": "2026-12-05T03:04:00.000Z", "source": "kubernetes"})
        ]
    );
    // The API server every pod is told of, when no URL is given.
    let closed = closed_port().await?.to_string();
    let from_pod = with(
        &with(&base, "ONEUPTIME_BACKUP_REPORT_API_URL", ""),
        "KUBERNETES_SERVICE_HOST",
        "127.0.0.1",
    );
    let from_pod = with(&from_pod, "KUBERNETES_SERVICE_PORT", &closed);
    assert_eq!(
        run_cnpg(&from_pod).await?,
        (
            1,
            could_not(
                &format!("ECONNREFUSED: connect ECONNREFUSED 127.0.0.1:{closed}"),
                ""
            )
        )
    );
    // A token that cannot be sent in a header.
    std::fs::write(account.join("token"), "a\nb\n")?;
    assert_eq!(
        run_cnpg(&base).await?,
        (
            1,
            could_not(
                "ERR_INVALID_CHAR: Invalid character in header content [\"Authorization\"]",
                ""
            )
        )
    );
    Ok(())
}

#[test]
fn the_api_server_is_where_a_pod_is_told_it_is() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |key: &str| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        }
    };
    assert_eq!(api_server_url(&env(&[])), "https://kubernetes.default.svc");
    assert_eq!(
        api_server_url(&env(&[("KUBERNETES_SERVICE_HOST", "")])),
        "https://kubernetes.default.svc"
    );
    assert_eq!(
        api_server_url(&env(&[("KUBERNETES_SERVICE_HOST", "10.96.0.1")])),
        "https://10.96.0.1:443"
    );
    assert_eq!(
        api_server_url(&env(&[
            ("KUBERNETES_SERVICE_HOST", "fd00::1"),
            ("KUBERNETES_SERVICE_PORT", "6443")
        ])),
        "https://[fd00::1]:6443"
    );
}

/// A certificate authority named `name`, made for one test, and its PEM.
fn test_ca(name: &str) -> Result<(CertifiedIssuer<'static, KeyPair>, String), rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(params, KeyPair::generate()?)?;
    let pem = ca.pem();
    Ok((ca, pem))
}

/// An API server over HTTPS at 127.0.0.1, its certificate signed by `ca`,
/// answering every request with `body`.
async fn https_api(
    ca: &CertifiedIssuer<'static, KeyPair>,
    body: String,
) -> Result<u16, Box<dyn std::error::Error>> {
    let key = KeyPair::generate()?;
    let certificate = CertificateParams::new(vec!["127.0.0.1".to_string()])?.signed_by(&key, ca)?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![certificate.der().clone()],
        PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let Ok(mut stream) = acceptor.accept(socket).await else {
                continue;
            };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                match stream.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            let answer = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(answer.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    Ok(port)
}

#[tokio::test]
async fn the_api_server_is_trusted_by_the_service_accounts_ca_alone() -> TestResult {
    let app = Fake::start().await?;
    let (ca, ca_pem) = test_ca("kubernetes")?;
    let body = json!({"items": [backup("b-1", CLUSTER, "2026-12-04T03:00:00Z", json!({"phase": "completed", "stoppedAt": "2026-12-04T03:05:00Z"}))]}).to_string();
    let port = https_api(&ca, body).await?;
    let folder = tempfile::tempdir()?;
    std::fs::write(folder.path().join("token"), "token-123")?;
    std::fs::write(folder.path().join("ca.crt"), &ca_pem)?;
    let base = cronjob(
        &app.port.to_string(),
        &format!("https://127.0.0.1:{port}"),
        &folder.path().to_string_lossy(),
    );
    assert_eq!(
        run_cnpg(&base).await?,
        (0, line(&format!("OneUptime was told that the newest backup of {CLUSTER}, b-1, completed at 2026-12-04T03:05:00.000Z. {TOLD}")))
    );
    assert_eq!(app.taken().len(), 1);
    // Another CA does not vouch for it, and a ca.crt that is no certificate trusts nothing.
    let (_, other_pem) = test_ca("another cluster")?;
    std::fs::write(folder.path().join("ca.crt"), &other_pem)?;
    let (code, said) = run_cnpg(&base).await?;
    assert_eq!(code, 1);
    assert!(said.starts_with("Could not read the CloudNativePG backups in the namespace oneuptime (UNABLE_TO_VERIFY_LEAF_SIGNATURE: unable to verify the first certificate), so OneUptime was not told about them."), "{said}");
    std::fs::write(
        folder.path().join("ca.crt"),
        "-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n",
    )?;
    let (code, said) = run_cnpg(&base).await?;
    assert_eq!(code, 1);
    assert!(
        said.starts_with("Could not read the CloudNativePG backups in the namespace oneuptime ("),
        "{said}"
    );
    assert!(app.taken().is_empty());
    Ok(())
}

#[test]
fn file_errors_are_said_as_node_says_them() {
    let error = |code: i32| {
        fs_error_text(
            &std::io::Error::from_raw_os_error(code),
            "/etc/oneuptime/key",
        )
    };
    assert_eq!(
        error(2),
        "ENOENT: no such file or directory, open '/etc/oneuptime/key'"
    );
    assert_eq!(
        error(13),
        "EACCES: permission denied, open '/etc/oneuptime/key'"
    );
    assert_eq!(
        error(20),
        "ENOTDIR: not a directory, open '/etc/oneuptime/key'"
    );
    assert_eq!(error(21), "EISDIR: illegal operation on a directory, read");
    assert_eq!(error(40), std::io::Error::from_raw_os_error(40).to_string());
}

#[test]
fn times_are_read_as_date_parse_reads_an_iso_time() -> TestResult {
    let iso = |text: &str| time_of(text).map(|time| iso_of(&time));
    for (text, expected) in [
        ("2026-12-04T03:00:00+02:00", "2026-12-04T01:00:00.000Z"),
        ("2026-12-04T03:00:00-05:30", "2026-12-04T08:30:00.000Z"),
        ("2026-12-04", "2026-12-04T00:00:00.000Z"),
        ("2026-12", "2026-12-01T00:00:00.000Z"),
        ("2026", "2026-01-01T00:00:00.000Z"),
        ("2026-12-04 03:00:00Z", "2026-12-04T03:00:00.000Z"),
        ("2026-12-04T03:00Z", "2026-12-04T03:00:00.000Z"),
        ("2026-12-06T03:07:30.5Z", "2026-12-06T03:07:30.500Z"),
        ("2026-12-04T03:00:00.123456Z", "2026-12-04T03:00:00.123Z"),
    ] {
        assert_eq!(iso(text).as_deref(), Some(expected), "{text}");
    }
    // A date and time with no offset is this machine's local time.
    let local = Local
        .with_ymd_and_hms(2026, 12, 4, 3, 0, 0)
        .earliest()
        .map(|time| iso_of(&time.to_utc()));
    assert_eq!(iso("2026-12-04T03:00"), local);
    assert_eq!(iso("2026-12-04T03:00:00"), local);
    // Not a time, for Date.parse either.
    for text in [
        "",
        "nope",
        "2026-13-01",
        "2026-12-32",
        "2026-12-04T03",
        "2026-12-04X03:00",
        "2026-12-04T03:00:00.Z",
        "2026-12-04T03:00:00+99:00",
        "2026-12-04T25:00",
        "2026-12-04T03:00:00Zjunk",
    ] {
        assert_eq!(iso(text), None, "{text}");
    }
    // What V8 guesses at outside the ISO format (a year 20261, 2026-01-04,
    // 01:00Z, 03:00Z) is not taken: --finished-at takes an ISO time.
    for text in [
        "20261",
        "2026-1-04",
        "2026-12-04T03:00+0200",
        "December 4, 2026 03:00 UTC",
    ] {
        assert_eq!(iso(text), None, "{text}");
    }
    Ok(())
}
