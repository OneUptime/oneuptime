//! Has the owners of a monitor told when some of its criteria could not be judged for an hour
//! (#17765).
//!
//! A criteria that compares a check with earlier data is undecided while that data cannot be
//! read, and one with a JavaScript expression while that is stopped before its end: it opens and
//! resolves nothing. The log of the monitor says so at each check, but nobody reads the log of a
//! monitor that is quiet.
//!
//! What a poll of a network device did not bring is told of the device itself, and to nobody
//! here: a site that is cut off would have a message for each of its devices. Nor is what a look
//! for silence leaves to the next email, report or poll.

use super::{Judged, PgMonitorEvaluator};
use crate::criteria::{may_stay_undecided, stored_id};
use crate::criteria_types::{is_look_for_email, is_unheard_of};
use crate::records::step_ids;
use crate::retry_hints::{conditions_of, judged_conditions};
use ou_cache::{CacheBackend, CacheError};
use ou_jobs::PgJobQueue;
use ou_workers::executors::monitors::criteria_not_judged_job;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// The namespace of what is not judged in the cache.
const NAMESPACE: &str = "monitor-criteria-not-judged";
/// Longer than any monitor waits for its next check.
const KEPT_FOR: Duration = Duration::from_secs(8 * 24 * 60 * 60);
/// How long criteria are not judged before the owners are told.
const TOLD_AFTER_MS: i64 = 60 * 60 * 1_000;

/// What none of the last checks of a monitor could judge.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NotJudged {
    /// When the first of those checks was made, for each step with such a criteria.
    since: BTreeMap<String, i64>,
    are_owners_told: bool,
}

impl NotJudged {
    /// Takes in the check of a step at `now_ms`. True when the owners are to be told of it.
    fn take_in(&mut self, step_id: &str, is_undecided: bool, now_ms: i64) -> bool {
        if !is_undecided {
            self.since.remove(step_id);
            return false;
        }
        let since = *self.since.entry(step_id.to_string()).or_insert(now_ms);
        !self.are_owners_told && now_ms - since >= TOLD_AFTER_MS
    }
}

impl PgMonitorEvaluator {
    /// Remembers whether the check left criteria undecided, and has the owners told once when
    /// that has been so for an hour. What fails here is logged: the check counts all the same.
    pub(super) async fn note_what_is_not_judged(&self, judged: &Judged<'_>, undecided: &[String]) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        let mut conditions = judged_conditions(judged.step).into_iter();
        let may_be_undecided = conditions.any(may_stay_undecided);
        // Neither a trap nor a poll that the device did not answer says whether they can be judged,
        // nor does a look for what did not come.
        let is_offline =
            judged.check.pointer("/snmpResponse/isOnline") == Some(&Value::Bool(false));
        let is_look = is_look_for_email(judged.check) || is_unheard_of(judged.check);
        if judged.is_event || is_offline || is_look || !may_be_undecided {
            return;
        }
        let undecided: Vec<&Map<String, Value>> = undecided
            .iter()
            .filter_map(|id| judged.criteria.get(id).copied())
            .filter(|criteria| conditions_of(criteria).any(may_stay_undecided))
            .collect();
        if let Err(error) = self
            .take_in_what_is_not_judged(cache, judged, &undecided)
            .await
        {
            let monitor_id = judged.monitor_id;
            tracing::warn!(%monitor_id, %error, "could not remember which criteria are not judged");
        }
    }

    async fn take_in_what_is_not_judged(
        &self,
        cache: &dyn CacheBackend,
        judged: &Judged<'_>,
        undecided: &[&Map<String, Value>],
    ) -> Result<(), CacheError> {
        let monitor_id = judged.monitor_id;
        let key = format!("{NAMESPACE}:{monitor_id}");
        let kept = cache.get(&key).await?;
        if kept.is_none() && undecided.is_empty() {
            return Ok(());
        }
        let mut not_judged: NotJudged = kept
            .and_then(|kept| serde_json::from_str(&kept).ok())
            .unwrap_or_default();
        let steps = step_ids(&judged.monitor.steps);
        not_judged
            .since
            .retain(|step_id, _| steps.contains(step_id));

        let step_id = stored_id(judged.step.get("id")).unwrap_or_default();
        let now_ms = judged.now.timestamp_millis();
        if not_judged.take_in(&step_id, !undecided.is_empty(), now_ms) {
            let names: Vec<String> = undecided
                .iter()
                .filter_map(|criteria| criteria.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect();
            let job = criteria_not_judged_job(monitor_id, &names);
            match PgJobQueue::new(self.pool.clone()).enqueue(&job).await {
                Ok(_) => not_judged.are_owners_told = true,
                Err(error) => {
                    tracing::error!(%monitor_id, %error, "could not have the owners of a monitor told that its criteria are not judged");
                }
            }
        }
        if not_judged.since.is_empty() {
            cache.delete(&key).await
        } else {
            cache
                .set(&key, json!(not_judged).to_string(), KEPT_FOR)
                .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    #[test]
    fn owners_are_told_after_an_hour_and_once_until_everything_is_judged_again() {
        let mut not_judged = NotJudged::default();
        assert!(!not_judged.take_in("one", true, 0));
        assert!(!not_judged.take_in("one", true, 59 * MINUTE));
        assert!(not_judged.take_in("one", true, 60 * MINUTE));
        // Until the job is queued, each check says it is time.
        assert!(not_judged.take_in("one", true, 61 * MINUTE));
        not_judged.are_owners_told = true;
        assert!(!not_judged.take_in("one", true, 62 * MINUTE));
        assert!(!not_judged.take_in("other", true, 0));
        assert!(!not_judged.take_in("other", true, 70 * MINUTE));

        assert!(!not_judged.take_in("one", false, 71 * MINUTE));
        assert_eq!(Vec::from_iter(not_judged.since.keys()), ["other"]);
        assert!(!not_judged.take_in("other", false, 72 * MINUTE));
        assert!(not_judged.since.is_empty());
    }

    #[test]
    fn one_check_that_is_judged_starts_the_hour_again() {
        let mut not_judged = NotJudged::default();
        assert!(!not_judged.take_in("one", true, 0));
        assert!(!not_judged.take_in("one", false, 30 * MINUTE));
        assert!(!not_judged.take_in("one", true, 31 * MINUTE));
        assert!(!not_judged.take_in("one", true, 90 * MINUTE));
        assert!(not_judged.take_in("one", true, 91 * MINUTE));
    }
}
