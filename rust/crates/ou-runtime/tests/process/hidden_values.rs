//! What a probe logs while it runs a check says none of the values it was told to keep out:
//! neither what it prints nor what it sends to OneUptime.

use ou_runtime::hidden_values::keep_out_of_logs;
use ou_runtime::own_telemetry::OwnTelemetryCollector;
use ou_runtime::{faults, init_tracing_with_collector, LogOutput, LogStream};
use std::process::Command;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEST: &str = "hidden_values::no_line_says_a_value_while_it_is_kept_out";

/// Set for the process the test starts.
const ROLE: &str = "OU_TEST_HIDDEN_VALUES_PROCESS";

/// A host and a PIN.
const VALUES: [&str; 2] = ["db-7q.internal.example.com", "48213925"];

/// A check that fails, as a probe that is told all it can be told logs it.
fn runs_a_check() -> TestResult {
    faults::stop_on_panic();
    faults::keep_running_as("probe");
    let collector = OwnTelemetryCollector::new();
    collector.configure(true, true, false, 1.0);
    let output = LogOutput {
        service: "probe",
        json: false,
        stream: LogStream::Stdout,
    };
    init_tracing_with_collector(output, "debug", Some(&collector));

    let [host, pin] = VALUES;
    let kept_out = keep_out_of_logs(VALUES.map(str::to_string).to_vec());
    let check = tracing::info_span!("check", host, pin = 48_213_925_u64);
    check.in_scope(|| {
        tracing::debug!(
            host,
            pin = 48_213_925_u64,
            tries = 2,
            "asks https://DB-7Q.Internal.Example.com/?pin={pin}"
        );
    });
    drop(check);
    // A part of it on a thread of its own, as a library has them.
    let part = std::thread::spawn(move || assert!(host.is_empty(), "{host} sent no answer"));
    assert!(part.join().is_err());
    // The panic is logged by a thread of its own.
    let started = Instant::now();
    while collector.pending_logs() < 2 && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("sends {:?}", collector.drain_logs(100));
    println!("sends {:?}", collector.drain_spans(100));
    drop(kept_out);
    tracing::info!("the check of {host} is over");
    Ok(())
}

#[test]
fn no_line_says_a_value_while_it_is_kept_out() -> TestResult {
    if std::env::var_os(ROLE).is_some() {
        return runs_a_check();
    }
    let ended = Command::new(std::env::current_exe()?)
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, "1")
        .output()?;
    let printed = String::from_utf8(ended.stdout)?;
    let said = String::from_utf8(ended.stderr)?;
    assert!(ended.status.success(), "{printed}{said}");
    let asks = "asks https://[REDACTED]/?pin=[REDACTED] host=[REDACTED] pin=[REDACTED] tries=2";
    assert!(printed.contains(asks), "{printed}");
    assert!(said.contains("[REDACTED] sent no answer"), "{said}");
    let sent = printed.lines().filter(|line| line.starts_with("sends "));
    let sent: String = sent.collect();
    assert!(
        sent.contains("sent no answer") && sent.contains("asks https:"),
        "{sent}"
    );
    // Only once the check is over.
    let over = "the check of db-7q.internal.example.com is over";
    let all = (printed + &said).to_lowercase();
    assert_eq!(all.matches(over).count(), 1, "{all}");
    for value in VALUES {
        assert_eq!(
            all.matches(value).count(),
            over.matches(value).count(),
            "{all}"
        );
    }
    Ok(())
}
