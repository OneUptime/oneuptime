//! The answers to the status checks, the lines OneUptime logs and the errors it meets, as
//! StatusAPI.ts, Logger.ts, Telemetry.ts and LogExportQueue.ts define them.

use tracing::Level;

use super::{counter, gauge, Metric};

pub static CHECK_SUCCESS: Metric = counter(
    "status.check.success",
    "1",
    &[],
    "Status check success counter",
);
pub static READY_SUCCESS: Metric = counter(
    "status.ready.success",
    "1",
    &[],
    "Ready check success counter",
);
pub static READY_FAILED: Metric = counter(
    "status.ready.failed",
    "1",
    &[],
    "Ready check failure counter",
);
pub static LIVE_SUCCESS: Metric = counter(
    "status.live.success",
    "1",
    &[],
    "Live check success counter",
);
pub static LIVE_FAILED: Metric =
    counter("status.live.failed", "1", &[], "Live check failure counter");
pub static DEPENDENCY_CHECK_COUNT: Metric = counter(
    "status.dependency.check.count",
    "1",
    &["dependency", "outcome"],
    "Number of datastore dependency health checks handled (/status/database, /status/analytics-database, /status/global-cache), partitioned by dependency and outcome.",
);
pub static LOG_COUNT: Metric = counter(
    "oneuptime.log.count",
    "1",
    &["severity"],
    "Number of log records emitted by this service, partitioned by severity.",
);
pub static LOG_DROPPED: Metric = counter(
    "oneuptime.log.dropped.count",
    "1",
    &[],
    "Number of log lines this service did not print, because its output was read more slowly than it logged.",
);
pub static FAULT_COUNT: Metric = counter(
    "oneuptime.fault.count",
    "1",
    &["error.class", "error.type"],
    "Faults by fault domain and type, including the ones deliberately kept out of the Issues list.",
);
pub static LOG_PROCESSED: Metric = counter(
    "otel.sdk.processor.log.processed",
    "1",
    &["error.type"],
    "Number of log records processed by the OTLP log export queue, including queue-full drops and export failures.",
);
pub static LOG_QUEUE_SIZE: Metric = gauge(
    "otel.sdk.processor.log.queue.size",
    "1",
    &[],
    "Number of log records currently buffered in the OTLP log export queue.",
);
pub static LOG_QUEUE_CAPACITY: Metric = gauge(
    "otel.sdk.processor.log.queue.capacity",
    "1",
    &[],
    "Maximum number of log records the OTLP log export queue can buffer before dropping.",
);

/// Every metric of the page's health checks, logs and faults table, in its order.
pub static ALL: [&Metric; 12] = [
    &CHECK_SUCCESS,
    &READY_SUCCESS,
    &READY_FAILED,
    &LIVE_SUCCESS,
    &LIVE_FAILED,
    &DEPENDENCY_CHECK_COUNT,
    &LOG_COUNT,
    &LOG_DROPPED,
    &FAULT_COUNT,
    &LOG_PROCESSED,
    &LOG_QUEUE_SIZE,
    &LOG_QUEUE_CAPACITY,
];

/// Every health-check, log, fault and OTLP log export metric is recorded.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// A datastore `/status/...` checks (`dependency`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dependency {
    /// PostgreSQL, at `/status/database`.
    Database,
    /// ClickHouse, at `/status/analytics-database`.
    AnalyticsDatabase,
    /// Valkey, at `/status/global-cache`.
    GlobalCache,
}

impl Dependency {
    /// The dependency's name, as the metrics say it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::AnalyticsDatabase => "analytics_database",
            Self::GlobalCache => "global_cache",
        }
    }
}

/// Counts one answer to `dependency`'s check: a success when it answered.
pub fn record_dependency_check(dependency: Dependency, answered: bool) {
    let outcome = if answered { "success" } else { "failure" };
    DEPENDENCY_CHECK_COUNT.add(
        1.0,
        &[("dependency", dependency.as_str()), ("outcome", outcome)],
    );
}

/// Counts one line logged at `level`, by its severity in lower case, as Node's logger
/// counted each record it emitted.
pub fn record_log_line(level: &Level) {
    let severity = match level.as_str() {
        "ERROR" => "error",
        "WARN" => "warn",
        "INFO" => "info",
        "DEBUG" => "debug",
        _ => "trace",
    };
    LOG_COUNT.add(1.0, &[("severity", severity)]);
}

/// Counts one line that was dropped on its way to the process's output ([`crate::printing`]).
pub fn record_dropped_log_line() {
    LOG_DROPPED.add(1.0, &[]);
}

/// Counts `count` log records processed by the OTLP log export queue
/// (`otel.sdk.processor.log.processed`): without `error.type` when sent, or with
/// `error.type` (`"queue_full"` or `"export_failed"`) when lost.
pub fn record_log_processed(count: usize, error_type: Option<&str>) {
    if count == 0 {
        return;
    }
    match error_type {
        Some(reason) => LOG_PROCESSED.add(count as f64, &[("error.type", reason)]),
        None => LOG_PROCESSED.add(count as f64, &[]),
    }
}

/// Reads the OTLP log export queue's current `(size, capacity)` when active, or `None`
/// while no OTLP log exporter is exporting.
pub fn observe_log_export_queue<F>(read: F)
where
    F: Fn() -> Option<(usize, usize)> + Send + Sync + 'static,
{
    let read = std::sync::Arc::new(read);
    let for_size = std::sync::Arc::clone(&read);
    LOG_QUEUE_SIZE.observe(move || {
        for_size()
            .map(|(size, _)| vec![(size as f64, Vec::new())])
            .unwrap_or_default()
    });
    LOG_QUEUE_CAPACITY.observe(move || {
        read()
            .map(|(_, capacity)| vec![(capacity as f64, Vec::new())])
            .unwrap_or_default()
    });
}

/// Fault domain of an error, matching Node's `Types/Telemetry/ErrorClass.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultClass {
    /// Defect in OneUptime's own code (`code-fault`).
    CodeFault,
    /// Invalid caller input or missing user resource (`user-error`).
    UserError,
    /// Expected refusal: auth, permissions, rate limit, billing, conflict (`expected-denial`).
    ExpectedDenial,
    /// Environmental or transient dependency failure (`infrastructure`).
    Infrastructure,
    /// Unclassified failure (`unknown`).
    Unknown,
}

impl FaultClass {
    /// The fault class as Node records it on `oneuptime.fault.count`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CodeFault => "code-fault",
            Self::UserError => "user-error",
            Self::ExpectedDenial => "expected-denial",
            Self::Infrastructure => "infrastructure",
            Self::Unknown => "unknown",
        }
    }
}

/// Marker extension attached to an Axum `Response` once its fault has already been counted
/// in `oneuptime.fault.count`, so outer middleware never double-counts the same error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedFault;

/// Counts one fault in `oneuptime.fault.count`, by fault domain (`error.class`) and
/// bounded error type (`error.type`) (`Telemetry.incrementFaultCounter`).
pub fn record_fault(class: FaultClass, error_type: &str) {
    let trimmed = error_type.trim();
    let bounded = if trimmed.is_empty() {
        "Error"
    } else {
        let mut end = trimmed.len().min(64);
        while !trimmed.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        &trimmed[..end]
    };
    FAULT_COUNT.add(
        1.0,
        &[("error.class", class.as_str()), ("error.type", bounded)],
    );
}

/// Maps an HTTP error status code (`>= 400`) to Node's `(ErrorClass, exceptionType)` pair
/// for routes that did not attach a more specific fault via `ou-base-api`.
pub const fn fault_for_http_status(status: u16) -> Option<(FaultClass, &'static str)> {
    match status {
        400 => Some((FaultClass::UserError, "BadDataException")),
        401 => Some((FaultClass::ExpectedDenial, "NotAuthenticatedException")),
        402 => Some((FaultClass::ExpectedDenial, "PaymentRequiredException")),
        403 => Some((FaultClass::ExpectedDenial, "ForbiddenException")),
        404 => Some((FaultClass::UserError, "NotFoundException")),
        405 => Some((FaultClass::UserError, "TenantNotFoundException")),
        406 => Some((FaultClass::ExpectedDenial, "SsoAuthorizationException")),
        408 => Some((FaultClass::Infrastructure, "TimeoutException")),
        409 => Some((FaultClass::ExpectedDenial, "ConflictException")),
        413 => Some((FaultClass::UserError, "PayloadTooLargeException")),
        415 => Some((FaultClass::Infrastructure, "UnableToReachServerException")),
        422 => Some((FaultClass::ExpectedDenial, "NotAuthorizedException")),
        429 => Some((FaultClass::ExpectedDenial, "TooManyRequestsException")),
        500 => Some((FaultClass::CodeFault, "ServerException")),
        502 | 503 => Some((FaultClass::Infrastructure, "ServiceUnavailableException")),
        504 => Some((FaultClass::Infrastructure, "QueryTimeoutException")),
        _ if matches!(status, 400..=499) => Some((FaultClass::UserError, "BadRequestException")),
        _ if matches!(status, 500..=599) => Some((FaultClass::CodeFault, "ServerException")),
        _ => None,
    }
}
