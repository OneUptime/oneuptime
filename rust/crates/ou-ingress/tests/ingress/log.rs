//! What the sidecar says, where, and in which words: `[ingress]` lines from
//! the copies from the app, as `CertificateFetch.js` writes them, and
//! Common's logger's lines from the database sidecar; and the settings and
//! clock every way of copying shares.

use std::path::PathBuf;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use ou_ingress::{
    custom_domains_every, process_env, Clock, ConsoleLog, Log, LogLevel, MemoryLog, Paths,
    ServiceLog, SystemClock,
};
use serde_json::json;

use crate::support::{env_of, TestResult};

const LEVELS: [LogLevel; 4] = [
    LogLevel::Debug,
    LogLevel::Info,
    LogLevel::Warn,
    LogLevel::Error,
];

#[test]
fn the_database_sidecar_says_its_lines_as_commons_logger_does_from_log_level_up() -> TestResult {
    let at = Utc
        .with_ymd_and_hms(2026, 12, 13, 10, 0, 30)
        .single()
        .ok_or("no such time")?;
    let says = |pairs: &[(&str, &str)], level| {
        ServiceLog::from_env(&env_of(pairs)).line(level, "Hello.", at)
    };
    assert_eq!(
        says(&[], LogLevel::Info).as_deref(),
        Some("2026-12-13T10:00:30.000Z INFO Hello.")
    );
    assert_eq!(says(&[], LogLevel::Debug), None);
    assert_eq!(
        says(&[("LOG_LEVEL", " debug ")], LogLevel::Debug).as_deref(),
        Some("2026-12-13T10:00:30.000Z DEBUG Hello.")
    );
    for least in ["WARN", "warning"] {
        assert_eq!(says(&[("LOG_LEVEL", least)], LogLevel::Info), None);
        assert_eq!(
            says(&[("LOG_LEVEL", least)], LogLevel::Warn).as_deref(),
            Some("2026-12-13T10:00:30.000Z WARN Hello.")
        );
    }
    assert_eq!(says(&[("LOG_LEVEL", "ERROR")], LogLevel::Warn), None);
    assert_eq!(
        says(&[("LOG_LEVEL", "ERROR")], LogLevel::Error).as_deref(),
        Some("2026-12-13T10:00:30.000Z ERROR Hello.")
    );
    assert_eq!(says(&[("LOG_LEVEL", "OFF")], LogLevel::Error), None);
    assert_eq!(
        says(&[("LOG_LEVEL", "LOUD")], LogLevel::Info).as_deref(),
        Some("2026-12-13T10:00:30.000Z INFO Hello.")
    );
    let line = says(&[("LOG_FORMAT", " JSON ")], LogLevel::Error).ok_or("no line")?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line)?,
        json!({
            "time": "2026-12-13T10:00:30.000Z",
            "level": "ERROR",
            "service": "ingress",
            "message": "Hello.",
        })
    );
    assert!(format!("{:?}", ServiceLog::from_env(&env_of(&[]))).contains("ServiceLog"));
    Ok(())
}

#[test]
fn each_log_says_each_level_where_the_container_keeps_it() {
    // Debug and Info on standard output, Warn and Error on standard error:
    // nothing to read back, but nothing may fail.
    let quiet = ServiceLog::from_env(&env_of(&[("LOG_LEVEL", "WARN")]));
    let chatty = ServiceLog::from_env(&env_of(&[("LOG_LEVEL", "DEBUG")]));
    for level in LEVELS {
        ConsoleLog.say(level, "A line from the copies from the app.");
        chatty.say(level, "A line from the database sidecar.");
        quiet.say(level, "Said from Warn up.");
    }
}

#[test]
fn a_memory_log_keeps_each_line_with_its_level() {
    let log = MemoryLog::new();
    for (level, line) in LEVELS.iter().zip(["one", "two", "three", "four"]) {
        log.say(*level, line);
    }
    log.say(LogLevel::Error, "");
    assert_eq!(log.lines().len(), 5);
    assert_eq!(log.lines()[0], (LogLevel::Debug, "one".to_string()));
    assert_eq!(log.at(LogLevel::Error), ["four", ""]);
    assert_eq!(log.at(LogLevel::Warn), ["three"]);
    assert!(LogLevel::Debug < LogLevel::Error);
}

#[tokio::test]
async fn the_system_clock_is_the_hosts() {
    let before = Utc::now();
    let started = SystemClock.now();
    SystemClock.sleep(Duration::from_millis(1)).await;
    assert!(SystemClock.now() > started);
    assert!(SystemClock.wall() >= before);
}

#[test]
fn the_container_keeps_nginx_and_its_certificates_where_the_image_puts_them() {
    let paths = Paths::of_container(&env_of(&[]));
    assert_eq!(
        paths,
        Paths {
            certificates_directory: PathBuf::from("/etc/nginx/certs"),
            default_conf_path: PathBuf::from("/etc/nginx/conf.d/default.conf"),
            envsubst_script: PathBuf::from("/etc/nginx/envsubst-on-templates.sh"),
            log_directory: PathBuf::from("/var/log/nginx"),
            nginx: PathBuf::from("nginx"),
            nginx_conf_path: PathBuf::from("/etc/nginx/nginx.conf"),
            pid_file: PathBuf::from("/var/run/nginx.pid"),
            passwd: PathBuf::from("/etc/passwd"),
        }
    );
    let moved = Paths::of_container(&env_of(&[
        ("NGINX_CONF_PATH", "/tmp/nginx.conf"),
        ("NGINX_PID_FILE", "/tmp/nginx.pid"),
    ]));
    assert_eq!(moved.nginx_conf_path, PathBuf::from("/tmp/nginx.conf"));
    assert_eq!(moved.pid_file, PathBuf::from("/tmp/nginx.pid"));
    let blank = Paths::of_container(&env_of(&[("NGINX_PID_FILE", "")]));
    assert_eq!(blank.pid_file, PathBuf::from("/var/run/nginx.pid"));
}

#[test]
fn the_custom_domains_are_copied_every_15_minutes_and_every_minute_in_development() {
    assert_eq!(
        custom_domains_every(&env_of(&[])),
        Duration::from_secs(15 * 60)
    );
    assert_eq!(
        custom_domains_every(&env_of(&[("ENVIRONMENT", "production")])),
        Duration::from_secs(15 * 60)
    );
    assert_eq!(
        custom_domains_every(&env_of(&[("ENVIRONMENT", "development")])),
        Duration::from_secs(60)
    );
}

#[test]
fn the_environment_is_this_processs() {
    let env = process_env();
    assert_eq!(env.get("PATH").cloned(), std::env::var("PATH").ok());
}
