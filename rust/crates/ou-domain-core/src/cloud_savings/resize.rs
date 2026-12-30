//! Recovery helpers for instance resizes that stop a running machine first (`#21769`).
//!
//! Once a resize stops a running instance (`wasRunning: true`, past step `"start"`), a transient
//! cloud error, rate limit, or lack of capacity for the new type is retried each minute up to
//! [`MAX_WAITS`]. When retries are exhausted or the new type cannot be started, the resize rolls
//! back to the previous type and starts the machine. If rollback cannot start it either, the
//! failure states that the machine is still stopped and the approver and owners are emailed.

use super::cloud::{kept_text, CloudError, FailureKind, StepOutcome};
use serde_json::{json, Map, Value};

/// How many one-minute retries a resize rollback makes to restore the old type and start the
/// machine before giving up and alerting approvers and owners.
pub(super) const MAX_ROLLBACK_WAITS: i64 = 10;

/// Whether `action` is an instance resize that has already stopped a running machine.
pub(super) fn is_stopped_resize(kind: &str, progress: &Map<String, Value>) -> bool {
    kind == "ResizeInstance"
        && progress.get("wasRunning") == Some(&Value::Bool(true))
        && !matches!(kept_text(progress, "step"), "" | "start" | "done")
}

/// Whether an error after stopping the machine may pass on a retry a minute later.
pub(super) fn is_retryable_after_stop(error: &CloudError) -> bool {
    matches!(
        error.kind,
        FailureKind::Unavailable | FailureKind::RateLimited
    )
}

/// Whether AWS answered that the Availability Zone currently has no room for the instance type.
pub(super) fn is_aws_no_capacity(error: &CloudError) -> bool {
    let body = error.body.to_ascii_lowercase();
    let message = error.message.to_ascii_lowercase();
    [
        "insufficientinstancecapacity",
        "insufficientcapacity",
        "insufficientfreeaddressesinsubnet",
    ]
    .iter()
    .any(|needle| body.contains(needle) || message.contains(needle))
}

/// Whether Google Cloud answered that the zone currently has no room for the machine type.
pub(super) fn is_gcp_no_capacity(error: &CloudError) -> bool {
    let body = error.body.to_ascii_lowercase();
    let message = error.message.to_ascii_lowercase();
    [
        "zone_resource_pool_exhausted",
        "resource_pool_exhausted",
        "stockout",
    ]
    .iter()
    .any(|needle| body.contains(needle) || message.contains(needle))
}

/// How many times the resize's forward steps have waited.
pub(super) fn waits_of(progress: &Map<String, Value>) -> i64 {
    progress.get("waits").and_then(Value::as_i64).unwrap_or(0)
}

/// How many times the resize's rollback step has waited.
pub(super) fn rollback_waits_of(progress: &Map<String, Value>) -> i64 {
    progress
        .get("rollbackWaits")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// Transitions `progress` into the `"rollback"` step, preserving `reason`.
pub(super) fn begin_rollback(progress: &mut Map<String, Value>, reason: &str) {
    progress.insert("step".to_string(), json!("rollback"));
    if kept_text(progress, "rollbackReason").is_empty() {
        progress.insert("rollbackReason".to_string(), json!(reason));
    }
    progress
        .entry("rollbackWaits".to_string())
        .or_insert_with(|| json!(0));
}

/// Returns a waiting outcome for the `"rollback"` step, incrementing `"rollbackWaits"` without
/// tripping the forward step's `MAX_WAITS` cap.
pub(super) fn rollback_waiting(
    progress: &Map<String, Value>,
    summary: impl Into<String>,
) -> StepOutcome {
    let mut next = progress.clone();
    next.insert("step".to_string(), json!("rollback"));
    let waits = rollback_waits_of(&next);
    next.insert("rollbackWaits".to_string(), json!(waits + 1));
    StepOutcome {
        done: false,
        changed: true,
        summary: summary.into(),
        progress: next,
    }
}

/// Whether the resize failure error states that the instance was restarted before failing.
pub(super) fn was_restarted(error: &CloudError) -> bool {
    error.message.contains("and started again")
}

/// Builds the failure returned once rollback restored the old type and started the machine again.
pub(super) fn restarted_error(
    provider: &str,
    what: &str,
    to: &str,
    previous: &str,
    reason: &str,
) -> CloudError {
    let kept = if previous.is_empty() {
        "the size it was".to_string()
    } else {
        format!("a {previous}")
    };
    CloudError::settings(format!(
        "{provider} could not finish resizing {what} to {to}, so it was left {kept} and started again. {reason}"
    ))
}

/// Ensures a failure message explicitly states that the machine was stopped and is still off.
pub(super) fn still_stopped_message(reason: &str, what: &str) -> String {
    let trimmed = reason.trim();
    if trimmed.contains("still stopped") {
        return trimmed.to_string();
    }
    let sep = if trimmed.is_empty() { "" } else { " " };
    format!(
        "{trimmed}{sep}{what} was stopped for this resize and is still stopped; start it in your cloud's console."
    )
}

/// Marks `error` with a message that explicitly says `what` is still stopped.
pub(super) fn left_stopped_error(error: CloudError, what: &str) -> CloudError {
    let message = still_stopped_message(&error.message, what);
    CloudError { message, ..error }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_resize_detection_and_error_classification_work() {
        let mut p = Map::new();
        assert!(!is_stopped_resize("ResizeInstance", &p));
        p.insert("wasRunning".into(), json!(true));
        p.insert("step".into(), json!("start"));
        assert!(!is_stopped_resize("ResizeInstance", &p));
        p.insert("step".into(), json!("wait-stopped"));
        assert!(is_stopped_resize("ResizeInstance", &p));
        assert!(!is_stopped_resize("StopInstance", &p));
        p.insert("step".into(), json!("done"));
        assert!(!is_stopped_resize("ResizeInstance", &p));

        let aws_cap = CloudError::from_status(
            "AWS instance start failed with HTTP 500.",
            500,
            "<Error><Code>InsufficientInstanceCapacity</Code></Error>".into(),
        );
        assert!(is_aws_no_capacity(&aws_cap));
        assert!(is_retryable_after_stop(&aws_cap));

        let gcp_cap = CloudError::from_status(
            "ZONE_RESOURCE_POOL_EXHAUSTED",
            404,
            r#"{"error":{"code":404,"message":"ZONE_RESOURCE_POOL_EXHAUSTED"}}"#.into(),
        );
        assert!(is_gcp_no_capacity(&gcp_cap));

        let restarted = restarted_error(
            "AWS",
            "instance i-1",
            "m5.xlarge",
            "m5.2xlarge",
            "No capacity.",
        );
        assert!(was_restarted(&restarted));
        assert!(restarted
            .message
            .contains("left a m5.2xlarge and started again"));

        let stopped = left_stopped_error(CloudError::settings("Connection off."), "Instance i-1");
        assert!(!was_restarted(&stopped));
        assert!(stopped.message.contains("is still stopped"));
        assert_eq!(
            still_stopped_message(&stopped.message, "Instance i-1"),
            stopped.message
        );
    }
}
