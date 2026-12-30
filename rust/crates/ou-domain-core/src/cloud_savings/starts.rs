//! The starts of what a schedule stopped, one try after the other (#18823).
//!
//! Most of what keeps a machine from starting is over some minutes later: its cloud has no room
//! for it just then, or does not answer. So a start that failed is tried again every five
//! minutes while working hours run. The owners are told once some tries have failed, or at once
//! when no further try can do it.

use super::cloud::{CloudError, FailureKind};
use serde_json::{json, Map, Value};

/// The failed tries after which the owners are told.
const TRIES_BEFORE_OWNERS_ARE_TOLD: u64 = 3;

/// The tries after which a stop whose resource is gone ends, though its owners could not be told.
const TRIES_TO_TELL_OF_A_LOSS: u64 = 100;

/// Where a stop's `undoProgress` keeps how often its start has failed, and what kind of failure
/// the last one was.
const FAILED_STARTS_KEY: &str = "failedStarts";
const LAST_FAILURE_KEY: &str = "lastFailure";

/// What stays of a stop's `undoProgress` when its next start begins.
pub(super) const KEPT_TRIES_SQL: &str = r#"jsonb_strip_nulls(jsonb_build_object(
    'failedStarts', "undoProgress"->'failedStarts', 'lastFailure', "undoProgress"->'lastFailure'))"#;

/// Where a start's progress keeps that the cloud took it: whether the machine runs is seen in the
/// steps after that.
const STARTED_KEY: &str = "started";

/// Whether the cloud took this start in a step before.
pub(super) fn was_started(progress: &Map<String, Value>) -> bool {
    progress.get(STARTED_KEY) == Some(&Value::Bool(true))
}

/// The progress of a start that the cloud took.
pub(super) fn with_started(progress: &Map<String, Value>) -> Map<String, Value> {
    let mut progress = progress.clone();
    progress.insert(STARTED_KEY.to_string(), Value::Bool(true));
    progress
}

/// Whether the resource is not in its cloud any more, so that nothing is left to start. An
/// Azure subscription that is not found says nothing of what is in it.
pub(super) fn is_gone(error: &CloudError) -> bool {
    error.kind == FailureKind::Settings
        && error.status == Some(404)
        && !error.body.contains("SubscriptionNotFound")
}

/// Whether only a person can repair it: a role, a setting, or the resource itself.
fn needs_a_person(error: &CloudError) -> bool {
    matches!(
        error.kind,
        FailureKind::Authentication | FailureKind::Permission | FailureKind::Settings
    )
}

/// Whether the owners hear of a start that failed `failed` times, now with this error.
pub(super) fn is_for_the_owners(error: &CloudError, failed: u64) -> bool {
    needs_a_person(error) || failed >= TRIES_BEFORE_OWNERS_ARE_TOLD
}

/// Whether a stop ends without a start: its resource is gone, and its owners know, or could not
/// be told for hours.
pub(super) fn is_over(error: &CloudError, failed: u64, are_owners_told: bool) -> bool {
    is_gone(error) && (are_owners_told || failed >= TRIES_TO_TELL_OF_A_LOSS)
}

/// How often a stop's start has failed (`undoProgress`).
pub(super) fn failed_starts(undo_progress: Option<&Value>) -> u64 {
    undo_progress
        .and_then(|progress| progress.get(FAILED_STARTS_KEY))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

/// Whether the last start failed as this one did.
pub(super) fn failed_the_same_way(undo_progress: Option<&Value>, error: &CloudError) -> bool {
    undo_progress
        .and_then(|progress| progress.get(LAST_FAILURE_KEY))
        .and_then(Value::as_str)
        == Some(error.kind.as_str())
}

/// The `undoProgress` of a stop that stands as `status` after `failed` failed starts, the last
/// of them with this error.
pub(super) fn after_failed_starts(status: &str, failed: u64, error: &CloudError) -> Value {
    json!({
        "from": status,
        FAILED_STARTS_KEY: failed,
        LAST_FAILURE_KEY: error.kind.as_str(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_for_a_person_a_later_try_or_the_end() {
        let gone = CloudError::gone("Instance i-1 was not found.");
        assert!(is_gone(&gone) && is_for_the_owners(&gone, 1));
        assert!(is_over(&gone, 1, true) && !is_over(&gone, 1, false));
        assert!(is_over(&gone, TRIES_TO_TELL_OF_A_LOSS, false));

        let switched_off = CloudError::settings("Savings actions are off.");
        assert!(!is_gone(&switched_off) && is_for_the_owners(&switched_off, 1));
        assert!(!is_over(&switched_off, 1_000, true));
        for status in [401, 403] {
            let refused = CloudError::from_status("Refused.", status, String::new());
            assert!(!is_gone(&refused) && is_for_the_owners(&refused, 1));
        }

        // No room, too many requests, no answer, a conflict: a later try may do it.
        for status in [409, 429, 500, 503] {
            let for_now = CloudError::from_status("Not now.", status, String::new());
            assert!(!is_gone(&for_now));
            assert!(!is_for_the_owners(&for_now, 2) && is_for_the_owners(&for_now, 3));
        }

        let unseen = CloudError {
            body: r#"{"error":{"code":"SubscriptionNotFound"}}"#.to_string(),
            ..CloudError::gone("The VM was not found.")
        };
        assert!(!is_gone(&unseen) && is_for_the_owners(&unseen, 1));
    }

    #[test]
    fn failed_starts_are_counted_on_the_stop() {
        assert_eq!(failed_starts(None), 0);
        assert_eq!(failed_starts(Some(&json!({ "from": "Applied" }))), 0);
        let no_room = CloudError::not_now("No room.");
        let progress = after_failed_starts("Applied", 2, &no_room);
        assert_eq!(
            progress,
            json!({ "from": "Applied", "failedStarts": 2, "lastFailure": "unavailable" })
        );
        assert_eq!(failed_starts(Some(&progress)), 2);
        assert!(failed_the_same_way(Some(&progress), &no_room));
        assert!(!failed_the_same_way(
            Some(&progress),
            &CloudError::gone("Gone.")
        ));
        assert!(!failed_the_same_way(None, &no_room));
    }

    #[test]
    fn a_start_remembers_that_its_cloud_took_it() {
        let progress = Map::from_iter([("from".to_string(), json!("Applied"))]);
        assert!(!was_started(&progress));
        let taken = with_started(&progress);
        assert!(was_started(&taken));
        assert_eq!(taken.get("from"), Some(&json!("Applied")));
    }
}
