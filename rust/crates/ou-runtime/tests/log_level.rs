//! A log level raised for a while (#12835): what a raise is, which one a process logs at,
//! and the logs following it - OneUptime's lines at the raised level until its time is up,
//! then at `LOG_LEVEL` again, the libraries' lines at `LOG_LEVEL` throughout.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_runtime::log_level::{
    apply_raised_log_level, raise_for, services_of, LogLevelSwitch, RaiseApplied, RaisedLogLevel,
};
use parking_lot::Mutex;
use serde_json::json;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::Registry;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The lines written, kept.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl Lines {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock()).to_string()
    }
}

impl Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Lines {
    type Writer = Lines;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn raise(service: &str, level: &str, lasts: chrono::Duration) -> RaisedLogLevel {
    let now = Utc::now();
    RaisedLogLevel {
        service: service.to_string(),
        level: level.to_string(),
        raised_at: (now - chrono::Duration::seconds(1)).to_rfc3339(),
        until: (now + lasts).to_rfc3339(),
        raised_by_user_id: Some("admin".to_string()),
    }
}

#[test]
fn a_raise_is_read_as_node_writes_it_and_nothing_else_raises() {
    let stored = json!({
        "service": "runner",
        "level": "DEBUG",
        "raisedAt": "2026-12-16T10:00:00.000Z",
        "until": "2026-12-16T11:00:00.000Z",
        "raisedByUserId": "5c3b3c7a-0000-4000-8000-000000000001",
    });
    let read = RaisedLogLevel::stored_for("runner", &stored.to_string());
    assert_eq!(read, RaisedLogLevel::parse(&stored));
    for other in ["probe", "Runner", ""] {
        assert_eq!(RaisedLogLevel::stored_for(other, &stored.to_string()), None);
    }
    assert_eq!(RaisedLogLevel::stored_for("runner", "{"), None);
    assert_eq!(
        read.as_ref()
            .map(|raise| raise.raised_by_user_id.as_deref()),
        Some(Some("5c3b3c7a-0000-4000-8000-000000000001"))
    );
    // What a check-in is answered with: who raised it stays on the server.
    let answer = read.map(|raise| raise.answer());
    assert_eq!(
        answer,
        Some(json!({
            "service": "runner",
            "level": "DEBUG",
            "raisedAt": "2026-12-16T10:00:00.000Z",
            "until": "2026-12-16T11:00:00.000Z",
            "raisedByUserId": null,
        }))
    );
    let carried = json!({ "status": "ok", "raisedLogLevel": answer });
    assert!(RaisedLogLevel::from_answer(&carried).is_some());
    assert!(RaisedLogLevel::from_answer(&json!({ "status": "ok" })).is_none());
    // An older server's bare level, a level no raise takes, a service there is not, and a
    // raise said to last longer than four hours, raise nothing.
    for refused in [
        json!("debug"),
        json!({ "service": "app", "level": "TRACE", "raisedAt": "2026-12-16T10:00:00Z", "until": "2026-12-16T11:00:00Z" }),
        json!({ "service": "mail", "level": "DEBUG", "raisedAt": "2026-12-16T10:00:00Z", "until": "2026-12-16T11:00:00Z" }),
        json!({ "service": "app", "level": "DEBUG", "raisedAt": "2026-12-16T10:00:00Z", "until": "2026-12-16T14:00:01Z" }),
        json!({ "service": "app", "level": "DEBUG", "raisedAt": "2026-12-16T10:00:00Z", "until": "2026-12-16T10:00:00Z" }),
    ] {
        assert_eq!(RaisedLogLevel::parse(&refused), None, "{refused}");
    }
}

#[test]
fn a_process_logs_at_the_most_verbose_raise_of_its_services() {
    assert_eq!(services_of("worker", false), vec!["worker"]);
    assert_eq!(services_of("critical-worker", true), vec!["worker"]);
    assert_eq!(
        services_of("telemetry-writer", true),
        vec!["telemetry-writer"]
    );
    assert_eq!(services_of("all", true), vec!["app", "worker"]);
    assert_eq!(services_of("api", false), vec!["app"]);

    let hour = chrono::Duration::hours(1);
    let app_warn = raise("app", "WARN", hour);
    let worker_debug = raise("worker", "DEBUG", hour);
    let probe_debug = raise("probe", "DEBUG", hour);
    let raises = vec![app_warn.clone(), worker_debug.clone(), probe_debug];
    let now = Utc::now();
    assert_eq!(raise_for(&raises, &["app"], now), Some(app_warn));
    assert_eq!(
        raise_for(&raises, &["app", "worker"], now),
        Some(worker_debug)
    );
    assert_eq!(raise_for(&raises, &["telemetry-writer"], now), None);
    let over = raise("app", "DEBUG", chrono::Duration::seconds(-1));
    assert_eq!(raise_for(&[over], &["app"], now), None);
}

/// OneUptime's debug lines are written while the raise holds and not after it, without
/// the raise being read again; a library's are not written at all; and the process says
/// when it starts and when it stops.
#[tokio::test]
async fn a_raise_lets_oneuptimes_lines_through_until_its_time_is_up() -> TestResult {
    let (switch, filter) = LogLevelSwitch::new("warn");
    let lines = Lines::default();
    let logs = Registry::default().with(filter).with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(lines.clone()),
    );
    let _logging = tracing::subscriber::set_default(logs);
    assert_eq!(switch.configured_level(), LevelFilter::WARN);

    tracing::debug!(target: "ou_workers::jobs", "before the raise");
    let held = raise("app", "DEBUG", chrono::Duration::milliseconds(600));
    assert_eq!(switch.apply(Some(&held)), RaiseApplied::Raised);
    assert_eq!(switch.apply(Some(&held)), RaiseApplied::Unchanged);
    assert_eq!(switch.current_level(), LevelFilter::DEBUG);
    assert_eq!(switch.applied(), Some(held.clone()));
    tracing::debug!(target: "ou_workers::jobs", "while raised");
    tracing::debug!(target: "oneuptime_runner", "the runner, while raised");
    tracing::debug!(target: "hyper::proto", "a library, while raised");

    tokio::time::sleep(Duration::from_millis(1200)).await;
    tracing::debug!(target: "ou_workers::jobs", "after the raise");
    assert_eq!(switch.current_level(), LevelFilter::WARN);
    assert_eq!(switch.applied(), None);

    let text = lines.text();
    assert!(!text.contains("before the raise"), "{text}");
    assert!(text.contains("while raised"), "{text}");
    assert!(text.contains("the runner, while raised"), "{text}");
    assert!(!text.contains("a library, while raised"), "{text}");
    assert!(!text.contains("after the raise"), "{text}");
    assert!(
        text.contains("Logging at DEBUG until"),
        "the process says it is raised: {text}"
    );
    assert!(
        text.contains("Logging at LOG_LEVEL=WARN again: the log level of the app is no longer raised to DEBUG."),
        "the process says it went back: {text}"
    );
    Ok(())
}

/// A raise to less than LOG_LEVEL logs changes nothing, LOG_LEVEL=OFF stays silent, and
/// ending a raise early goes back at once.
#[tokio::test]
async fn a_raise_never_logs_less_and_ends_when_told() -> TestResult {
    let (switch, filter) = LogLevelSwitch::new("debug");
    let lines = Lines::default();
    let logs = Registry::default().with(filter).with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(lines.clone()),
    );
    let _logging = tracing::subscriber::set_default(logs);
    let warn = raise("app", "WARN", chrono::Duration::hours(1));
    assert_eq!(switch.apply(Some(&warn)), RaiseApplied::AlreadyAsVerbose);
    tracing::debug!(target: "ou_app::features", "still at LOG_LEVEL");
    assert!(lines.text().contains("still at LOG_LEVEL"));
    assert_eq!(switch.apply(None), RaiseApplied::Configured);
    assert_eq!(switch.apply(None), RaiseApplied::Unchanged);

    let (off, _filter) = LogLevelSwitch::new("off");
    let debug = raise("app", "DEBUG", chrono::Duration::hours(1));
    assert_eq!(off.apply(Some(&debug)), RaiseApplied::AlreadyAsVerbose);
    assert_eq!(off.current_level(), LevelFilter::OFF);
    Ok(())
}

/// `LOG_LEVEL=DEBUG` shows what OneUptime does. What compiles the script engine writes tens of
/// thousands of lines at the first script, so it stays quiet unless `RUST_LOG` asks for it.
#[test]
fn what_compiles_the_script_engine_stays_quiet_at_debug() {
    let written = |rust_log: Option<&str>, log_level: &str| {
        let (filter, _) = ou_runtime::log_filter(rust_log, Some(log_level));
        let lines = Lines::default();
        let logs = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_env_filter(filter)
            .with_writer(lines.clone())
            .finish();
        tracing::subscriber::with_default(logs, || {
            tracing::debug!(target: "ou_app::features", "what OneUptime does");
            tracing::debug!(target: "cranelift_codegen::timing", "a step");
            tracing::debug!(target: "regalloc2::ion", "a step");
            tracing::debug!(target: "wasmtime_internal_cranelift::compiler", "a step");
            tracing::warn!(target: "wasmtime::runtime", "what a person should hear of");
        });
        let text = lines.text();
        ["what OneUptime does", "a step", "a person should hear"].map(|said| text.contains(said))
    };
    assert_eq!(written(None, "DEBUG"), [true, false, true]);
    assert_eq!(written(None, "INFO"), [false, false, true]);
    assert_eq!(written(None, "OFF"), [false, false, false]);
    assert_eq!(written(Some("debug"), "INFO"), [true, true, true]);
}

/// Where the logs were not set up to follow a raise, applying one says it changed nothing.
#[test]
fn a_process_whose_logs_cannot_follow_a_raise_says_so() {
    let debug = raise("app", "DEBUG", chrono::Duration::hours(1));
    assert_eq!(
        apply_raised_log_level(Some(&debug)),
        RaiseApplied::NotSwitchable
    );
}
