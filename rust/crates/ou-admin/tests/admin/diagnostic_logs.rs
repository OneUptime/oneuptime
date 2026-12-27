//! OneUptime Health's Diagnostic Logs, and the support bundle's, hold the warnings and errors
//! of every OneUptime process (#16999, the Node release's `FleetLogStream`).

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use chrono::Utc;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::fleet_logs::FleetLogSender;
use ou_admin::fleet_processes::machine_hostname;
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState, HealthSettings};
use ou_base_api::{AuthResolver, InMemoryAuthResolver};
use ou_cache::{CacheBackend, CacheStructures, ValkeyCacheBackend};
use ou_runtime::fleet_logs::{this_process, FleetLogs, Line, Sender, MOST_LINES, MOST_WAITING};
use ou_runtime::log_level::{apply_raised_log_level, RaiseApplied, RaisedLogLevel};
use ou_runtime::{LogOutput, LogStream};
use ou_security::ClientIpResolver;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

use crate::support::{cluster_key_gate, send, TestResult};

/// The admin API of a worker, and the key a master admin's script asks it with.
fn worker(pool: PgPool, valkey: Option<Arc<ValkeyCacheBackend>>) -> (Router, String) {
    let key = Uuid::new_v4();
    let auth = InMemoryAuthResolver::new("diagnostic-logs-test");
    auth.set_master_api_key(key, Some(Uuid::new_v4().to_string()));
    let settings = HealthSettings {
        app_role: "critical-worker".to_string(),
        ..HealthSettings::default()
    };
    let state = AdminState::new(
        pool,
        AdminSettings {
            host: "admin.example.test".to_string(),
            encryption: EncryptionSecrets::new("diagnostic-logs-test", None),
        },
        AdminServices {
            cluster_key: cluster_key_gate(),
            rate_limit_store: None,
            client_ip: ClientIpResolver::default(),
            installation_health: None,
        },
    )
    .with_health_settings(settings)
    .with_auth_resolver(Arc::new(auth) as Arc<dyn AuthResolver>);
    let state = match valkey {
        Some(valkey) => state.with_cache(valkey as Arc<dyn CacheBackend>),
        None => state,
    };
    (build_admin_router(state), key.to_string())
}

/// What `path` answers the master admin.
async fn get(
    (router, key): &(Router, String),
    path: &str,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let request = Request::get(path)
        .header("apikey", key)
        .body(Body::empty())?;
    let answer = send(router, request).await?;
    assert_eq!(answer.status, 200, "{path}: {}", answer.body);
    Ok(answer.json()?)
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// The levels, replicas and messages of the lines that hold `marker`, newest first.
fn lines_with<'a>(application: &'a Value, marker: &str) -> Vec<[&'a str; 3]> {
    list(&application["entries"])
        .iter()
        .map(|line| ["level", "replica", "message"].map(|key| line[key].as_str().unwrap_or("")))
        .filter(|[_, _, message]| message.contains(marker))
        .collect()
}

/// Another process than this test's.
fn another_process() -> &'static FleetLogs {
    Box::leak(Box::default())
}

fn line(level: &'static str, text: String) -> Line {
    Line {
        at: Utc::now(),
        level,
        text,
        reference: None,
        sent_by: None,
    }
}

async fn valkey(
) -> Result<Option<Arc<ValkeyCacheBackend>>, Box<dyn std::error::Error + Send + Sync>> {
    match ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? {
        Some(url) => Ok(Some(Arc::new(ValkeyCacheBackend::connect(&url).await?))),
        None => Ok(None),
    }
}

/// Sets up this process's log as the server does.
fn log_as_the_server() {
    let output = LogOutput {
        service: "api",
        json: true,
        stream: LogStream::Stderr,
    };
    ou_runtime::init_tracing_with_collector(output, "info", None);
}

#[tokio::test]
async fn a_warning_of_any_process_is_in_diagnostic_logs_and_in_the_support_bundle() -> TestResult {
    let (Some((_db, pool)), Some(valkey)) =
        (ou_db_pg::testing::fresh_pool().await?, valkey().await?)
    else {
        return Ok(());
    };
    log_as_the_server();
    let admin = worker(pool, Some(Arc::clone(&valkey)));
    let marker = Uuid::new_v4().simple().to_string();
    let (worker_name, app_name) = (format!("worker-{marker}"), format!("app-{marker}"));

    // This process logs as the server does, and another one an error.
    let mut own = FleetLogSender::new(Arc::clone(&valkey), this_process(), "worker", &worker_name);
    tracing::info!("nobody asked for {marker}");
    tracing::warn!(
        queue = "Worker",
        "{marker} waits, password=not-for-the-page"
    );
    own.send().await;
    let app = another_process();
    let mut sender = FleetLogSender::new(Arc::clone(&valkey), app, "app", &app_name);
    app.hold(line("ERROR", format!("{marker} failed")));
    sender.send().await;

    let path = format!("/api/admin/health/logs?part=application&search={marker}");
    let logs = get(&admin, &path).await?;
    let application = &logs["application"];
    let warning = format!("{marker} waits, password=[REDACTED] queue=Worker");
    let kept = [
        ["ERROR", app_name.as_str(), &format!("{marker} failed")],
        ["WARN", worker_name.as_str(), &warning],
    ];
    assert_eq!(lines_with(application, &marker), kept, "{application}");
    assert_eq!(application["source"], "fleet");
    let replicas = list(&application["replicas"]);
    for (role, name) in [("worker", &worker_name), ("app", &app_name)] {
        let process = json!({ "role": role, "replica": name });
        assert!(replicas.contains(&process), "{process} not in {replicas:?}");
    }

    // The support bundle is made of the same reading.
    let bundle = get(&admin, "/api/admin/health/support-bundle").await?;
    assert_eq!(lines_with(&bundle["logs"]["application"], &marker), kept);

    // While the log level is raised, the lines below WARN of OneUptime's own crates are there to
    // ask for.
    let raise = RaisedLogLevel::new("worker", "DEBUG", Utc::now(), 10, None);
    assert_eq!(apply_raised_log_level(Some(&raise)), RaiseApplied::Raised);
    tracing::debug!(target: "ou_admin::diagnostic_logs", "{marker} in detail");
    own.send().await;
    apply_raised_log_level(None);
    let logs = get(&admin, &format!("{path}&level=all")).await?;
    let newest = format!("{marker} in detail");
    let everything = lines_with(&logs["application"], &marker);
    assert_eq!(everything[0], ["DEBUG", worker_name.as_str(), &newest]);
    assert_eq!(everything[1..], kept);
    let logs = get(&admin, &path).await?;
    assert_eq!(lines_with(&logs["application"], &marker), kept);
    Ok(())
}

/// The keys of a role of the test's own hold no more than Node's did.
#[tokio::test]
async fn a_process_that_logs_a_lot_keeps_no_more_than_the_limit_and_says_so() -> TestResult {
    let Some(valkey) = valkey().await? else {
        return Ok(());
    };
    let role = format!("test-{}", Uuid::new_v4().simple());
    let logs = another_process();
    let mut sender = FleetLogSender::new(Arc::clone(&valkey), logs, &role, "one");
    let sends = MOST_LINES / MOST_WAITING + 3;
    for _ in 0..sends {
        for number in 0..MOST_WAITING + 7 {
            logs.hold(line("WARN", format!("line {number}")));
        }
        sender.send().await;
    }
    let stream = valkey
        .xrevrange(&format!("fleet-logs:{role}"), "+", "-", 2 * MOST_LINES)
        .await?;
    // Valkey cuts whole blocks of a hundred.
    let kept = stream.len();
    assert!((MOST_LINES..MOST_LINES + 100).contains(&kept), "{kept}");
    let newest = format!("{:?}", stream[0]);
    let said = "did not keep 7 warning and error lines this process logged since ";
    assert!(newest.contains(said), "{newest}");
    valkey.delete(&format!("fleet-logs:{role}")).await?;
    Ok(())
}

/// A relay to Valkey the test cuts, so that no other test's connection is touched.
struct Relay {
    url: String,
    task: tokio::task::JoinHandle<()>,
}

async fn relay(url: &str) -> Result<Relay, Box<dyn std::error::Error + Send + Sync>> {
    let valkey = url::Url::parse(url)?;
    let to = format!(
        "{}:{}",
        valkey.host_str().unwrap_or("127.0.0.1"),
        valkey.port().unwrap_or(6379)
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut through = valkey;
    let port = listener.local_addr()?.port();
    let _ = through.set_host(Some("127.0.0.1"));
    let _ = through.set_port(Some(port));
    let task = tokio::spawn(async move {
        // Dropped with the task: each connection is cut.
        let mut connections = tokio::task::JoinSet::new();
        while let Ok((mut near, _)) = listener.accept().await {
            let to = to.clone();
            connections.spawn(async move {
                if let Ok(mut far) = TcpStream::connect(to).await {
                    let _ = copy_bidirectional(&mut near, &mut far).await;
                }
            });
        }
    });
    Ok(Relay {
        url: through.to_string(),
        task,
    })
}

#[tokio::test]
async fn lines_wait_for_a_valkey_that_is_away_and_nothing_waits_for_it() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let relay = relay(&url).await?;
    let valkey = Arc::new(ValkeyCacheBackend::connect(&relay.url).await?);
    let logs = another_process();
    let mut sender = FleetLogSender::new(Arc::clone(&valkey), logs, "app", "one");
    relay.task.abort();
    for _ in 0..200 {
        if valkey.server_time_ms().await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    for number in 0..=MOST_WAITING {
        logs.hold(line("WARN", format!("line {number}")));
    }
    // It gives up in time, and the lines still wait: one more than fits is counted.
    tokio::time::timeout(Duration::from_secs(8), sender.send()).await?;
    let waiting = logs.take_waiting();
    assert_eq!(waiting.lines.len(), MOST_WAITING);
    assert_eq!(waiting.not_kept.count, 1);
    Ok(())
}

/// The default Docker Compose install: one server, and no Valkey.
#[tokio::test]
async fn a_server_without_valkey_shows_its_own_lines_and_its_global_probes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    log_as_the_server();
    let admin = worker(pool, None);
    let marker = Uuid::new_v4().simple().to_string();
    tracing::warn!("{marker} of the server, token=not-for-the-page");
    let probe = format!("probe-{marker}");
    this_process().hold(Line {
        sent_by: Some(Sender {
            role: "probe",
            replica: probe.clone(),
            stack: Some("at its place".to_string()),
        }),
        ..line("ERROR", format!("{marker} of a probe"))
    });

    let path = format!("/api/admin/health/logs?part=application&search={marker}");
    let logs = get(&admin, &path).await?;
    let application = &logs["application"];
    let server = machine_hostname();
    let of_server = format!("{marker} of the server, token=[REDACTED]");
    assert_eq!(
        lines_with(application, &marker),
        [
            ["ERROR", probe.as_str(), &format!("{marker} of a probe")],
            ["WARN", server.as_str(), &of_server],
        ],
        "{application}"
    );
    assert_eq!(application["entries"][0]["stack"], "at its place");
    assert_eq!(application["source"], "this-process");
    // It has no Valkey, which is nothing that failed.
    assert_eq!(application["unavailableReason"], Value::Null);
    let replicas = list(&application["replicas"]);
    for process in [
        json!({ "role": "worker", "replica": server }),
        json!({ "role": "probe", "replica": probe }),
    ] {
        assert!(replicas.contains(&process), "{process} not in {replicas:?}");
    }

    let errors = get(&admin, &format!("{path}&level=errors&role=probe")).await?;
    assert_eq!(lines_with(&errors["application"], &marker).len(), 1);
    let one = get(&admin, &format!("{path}&limit=1")).await?;
    assert_eq!(one["application"]["count"], 1);
    assert_eq!(one["application"]["isTruncated"], true);
    Ok(())
}
