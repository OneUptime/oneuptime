//! A process whose logs `ou_runtime` set up follows a raise: the switch is installed with
//! them, and applying a raise lets OneUptime's debug lines through until it ends. Its own
//! test binary, since a process sets up its logs once.

use chrono::Utc;
use ou_runtime::log_level::{
    apply_raised_log_level, log_level_switch, RaiseApplied, RaisedLogLevel,
};
use ou_runtime::{init_tracing_with_collector, LogOutput, LogStream};
use tracing::Level;

#[test]
fn a_process_whose_logs_ou_runtime_set_up_follows_a_raise() {
    let output = LogOutput {
        service: "api",
        json: false,
        stream: LogStream::Stderr,
    };
    init_tracing_with_collector(output, "warn", None);
    assert!(
        log_level_switch().is_some(),
        "the logs are filtered through the switch"
    );
    assert!(!tracing::enabled!(target: "ou_app::features", Level::DEBUG));

    let now = Utc::now();
    let raise = RaisedLogLevel::new("app", "DEBUG", now, 5, None);
    assert_eq!(apply_raised_log_level(Some(&raise)), RaiseApplied::Raised);
    assert!(tracing::enabled!(target: "ou_app::features", Level::DEBUG));
    assert!(!tracing::enabled!(target: "hyper::proto", Level::DEBUG));

    assert_eq!(apply_raised_log_level(None), RaiseApplied::Configured);
    assert!(!tracing::enabled!(target: "ou_app::features", Level::DEBUG));
}
