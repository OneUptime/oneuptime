//! Per-work-category HTTP 429 `Retry-After` backoff tracker matching
//! `packages/Probe/Utils/ServerBusy.ts` (`#7920`, `#8051`, `#14298`).

use crate::client::ProbeClientError;
use http::StatusCode;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Minimum interval between warning logs for the same work category (60 seconds).
pub const SERVER_BUSY_WARNING_EVERY: Duration = Duration::from_secs(60);
/// Default backoff when a 429 response carries no usable `Retry-After` header (10 seconds).
pub const DEFAULT_SERVER_BUSY_BACK_OFF: Duration = Duration::from_secs(10);
/// Shortest backoff accepted from a 429 response (1 second).
pub const MIN_SERVER_BUSY_BACK_OFF: Duration = Duration::from_secs(1);
/// Longest backoff accepted from a 429 response (60 seconds).
pub const MAX_SERVER_BUSY_BACK_OFF: Duration = Duration::from_secs(60);

/// Work category labels matching `ServerBusy.ts` call sites.
pub const WORK_MONITORS: &str = "monitors";
/// Interactive monitor tests category label.
pub const WORK_MONITOR_TESTS: &str = "monitor tests";
/// Scheduled network device polls category label.
pub const WORK_NETWORK_DEVICES: &str = "network devices";
/// On-demand network device diagnostics category label.
pub const WORK_NETWORK_DEVICE_DIAGNOSTICS: &str = "network device diagnostics";
/// Pending-work hint refresh category label.
pub const WORK_PENDING_WORK: &str = "pending work";
/// Discovery scans category label.
pub const WORK_DISCOVERY_SCANS: &str = "discovery scans";
/// Packet captures category label.
pub const WORK_PACKET_CAPTURES: &str = "packet captures";
/// Agentless host collections category label.
pub const WORK_HOST: &str = "Host collections";
/// VMware collections category label.
pub const WORK_VMWARE: &str = "VMware collections";
/// XCP-ng collections category label.
pub const WORK_XCP_NG: &str = "XCP-ng collections";
/// Storage array collections category label.
pub const WORK_STORAGE_ARRAY: &str = "storage array collections";
/// OpenStack collections category label.
pub const WORK_OPENSTACK: &str = "OpenStack collections";
/// OpenStack checks category label.
pub const WORK_OPENSTACK_CHECKS: &str = "OpenStack checks";
/// Data Security scans category label.
pub const WORK_DATA_SECURITY: &str = "Data Security scans";
/// Data Observability collections category label.
pub const WORK_DATA_OBSERVABILITY: &str = "Data Observability collections";

#[derive(Debug, Default)]
struct BusyEntry {
    back_off_until: Option<Instant>,
    last_warned_at: Option<Instant>,
    busy_since_last_warning: u64,
}

/// Thread-safe per-category backoff state for HTTP 429 control-plane responses.
#[derive(Debug, Clone, Default)]
pub struct ServerBusyTracker {
    entries: Arc<Mutex<BTreeMap<String, BusyEntry>>>,
}

impl ServerBusyTracker {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` when `error` is an HTTP 429 `Too Many Requests` answer.
    pub fn is_busy_error(error: &ProbeClientError) -> bool {
        matches!(
            error,
            ProbeClientError::HttpStatus { status, .. } if *status == StatusCode::TOO_MANY_REQUESTS
        )
    }

    /// Computes the clamped backoff duration for a busy response (`1s..=60s`, default `10s`).
    pub fn backoff_for_error(error: &ProbeClientError) -> Duration {
        match error {
            ProbeClientError::HttpStatus {
                retry_after: Some(ra),
                ..
            } => (*ra).clamp(MIN_SERVER_BUSY_BACK_OFF, MAX_SERVER_BUSY_BACK_OFF),
            _ => DEFAULT_SERVER_BUSY_BACK_OFF,
        }
    }

    /// Notes a busy answer for `work`, updating its backoff window and emitting a
    /// rate-limited warning (at most once per minute per work category).
    pub fn note(&self, work: &str, error: &ProbeClientError) -> Duration {
        self.note_at(work, Self::backoff_for_error(error), Instant::now())
    }

    /// Notes a busy answer with an explicit `wait` duration at `now` (useful in tests).
    pub fn note_at(&self, work: &str, wait: Duration, now: Instant) -> Duration {
        let clamped = wait.clamp(MIN_SERVER_BUSY_BACK_OFF, MAX_SERVER_BUSY_BACK_OFF);
        let mut entries = self.entries.lock();
        let entry = entries.entry(work.to_string()).or_default();
        let busy_count = entry.busy_since_last_warning.saturating_add(1);
        entry.back_off_until = Some(now + clamped);

        let secs = clamped.as_secs().max(1);
        if entry
            .last_warned_at
            .is_some_and(|last| now.saturating_duration_since(last) < SERVER_BUSY_WARNING_EVERY)
        {
            entry.busy_since_last_warning = busy_count;
            tracing::debug!(
                work,
                wait_seconds = secs,
                "The OneUptime server is busy handing out {work}; this probe asks again in {secs} s or more."
            );
            return clamped;
        }

        tracing::warn!(
            work,
            busy_count,
            wait_seconds = secs,
            "The OneUptime server is busy handing out {work}: {busy_count} fetch(es) answered busy since the last report. Nothing is lost - the {work} stay due, and this probe asks again in {secs} s or more."
        );
        entry.last_warned_at = Some(now);
        entry.busy_since_last_warning = 0;
        clamped
    }

    /// Returns `true` if `work` is still within its backoff window.
    pub fn is_backing_off(&self, work: &str) -> bool {
        self.is_backing_off_at(work, Instant::now())
    }

    /// Testable variant of [`Self::is_backing_off`] at an explicit `now`.
    pub fn is_backing_off_at(&self, work: &str, now: Instant) -> bool {
        let mut entries = self.entries.lock();
        let Some(entry) = entries.get_mut(work) else {
            return false;
        };
        let Some(until) = entry.back_off_until else {
            return false;
        };
        if now >= until {
            entry.back_off_until = None;
            return false;
        }
        tracing::debug!(
            work,
            "This probe waits as the OneUptime server asked before it asks for {work} again."
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::capture_logs;

    #[test]
    fn clamps_retry_after_and_rate_limits_warnings() {
        let tracker = ServerBusyTracker::new();
        let start = Instant::now();

        let err_zero = ProbeClientError::HttpStatus {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "busy".to_string(),
            retry_after: Some(Duration::ZERO),
            stated: "busy".to_string(),
            retry_after_value: Some("0".to_string()),
        };
        assert!(ServerBusyTracker::is_busy_error(&err_zero));
        assert_eq!(
            ServerBusyTracker::backoff_for_error(&err_zero),
            MIN_SERVER_BUSY_BACK_OFF
        );

        let err_huge = ProbeClientError::HttpStatus {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "busy".to_string(),
            retry_after: Some(Duration::from_secs(3600)),
            stated: "busy".to_string(),
            retry_after_value: Some("3600".to_string()),
        };
        assert_eq!(
            ServerBusyTracker::backoff_for_error(&err_huge),
            MAX_SERVER_BUSY_BACK_OFF
        );

        let err_none = ProbeClientError::HttpStatus {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "busy".to_string(),
            retry_after: None,
            stated: String::new(),
            retry_after_value: None,
        };
        assert_eq!(
            ServerBusyTracker::backoff_for_error(&err_none),
            DEFAULT_SERVER_BUSY_BACK_OFF
        );

        let (logs, _guard) = capture_logs();
        let wait = tracker.note_at(WORK_MONITORS, Duration::from_secs(15), start);
        assert_eq!(wait, Duration::from_secs(15));
        assert!(tracker.is_backing_off_at(WORK_MONITORS, start + Duration::from_secs(14)));
        assert!(!tracker.is_backing_off_at(WORK_MONITORS, start + Duration::from_secs(15)));

        // Second busy within 60s does not emit another warn line.
        tracker.note_at(
            WORK_MONITORS,
            Duration::from_secs(10),
            start + Duration::from_secs(20),
        );
        // After 60s it warns again, reporting both accumulated hits.
        tracker.note_at(
            WORK_MONITORS,
            Duration::from_secs(10),
            start + Duration::from_secs(65),
        );
        assert_eq!(logs.count("answered busy since the last report"), 2);
        assert_eq!(logs.count("2 fetch(es) answered busy"), 1);
    }
}
