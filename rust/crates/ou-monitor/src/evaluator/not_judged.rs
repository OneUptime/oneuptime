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
//!
//! The same is told of a monitor none of whose criteria are judged, because its queries ask for
//! more than a server can search, hold or wait for.

use super::{Judged, PgMonitorEvaluator};
use crate::criteria::{self, may_stay_undecided, stored_id};
use crate::criteria_types::{is_look_for_email, is_unheard_of};
use crate::evaluation_summary::MonitorEvaluationSummary;
use crate::records::step_ids;
use crate::retry_hints::{conditions_of, judged_conditions};
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::executors::monitors::{criteria_not_judged_job, monitor_over_limit_job};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// The namespaces in the cache of what is not judged, of the monitors that are over a limit, and
/// of the checks that wait.
const NAMESPACE: &str = "monitor-criteria-not-judged";
const OVER_LIMIT: &str = "monitor-over-limit";
const STILL_WAITS: &str = "monitor-check-still-waits";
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

/// A check of a step, and what is remembered of the ones before it.
struct CheckOfStep<'a> {
    /// Where that is in the cache.
    key: String,
    step_id: &'a str,
    /// The steps that the monitor has by now.
    steps: HashSet<String>,
    now: DateTime<Utc>,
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
        let step_id = stored_id(judged.step.get("id")).unwrap_or_default();
        let check = CheckOfStep {
            key: format!("{NAMESPACE}:{monitor_id}"),
            step_id: &step_id,
            steps: step_ids(&judged.monitor.steps),
            now: judged.now,
        };
        let names = undecided.iter().filter_map(|criteria| {
            let name = criteria.get("name").and_then(Value::as_str);
            name.map(str::to_string)
        });
        let job = (!undecided.is_empty())
            .then(|| criteria_not_judged_job(monitor_id, &names.collect::<Vec<_>>()));
        self.take_in_check(cache, check, job).await
    }

    /// Remembers whether a monitor was not judged because it is over a limit, and `why`, and has
    /// the owners told once when that has been so for an hour.
    pub(crate) async fn note_over_limit(
        &self,
        monitor_id: Uuid,
        why: Option<&criteria::NotJudged>,
        now: DateTime<Utc>,
    ) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        // Such a monitor has one step that is judged, whichever that is by now.
        let step_id = "";
        let check = CheckOfStep {
            key: format!("{OVER_LIMIT}:{monitor_id}"),
            step_id,
            steps: HashSet::from([step_id.to_string()]),
            now,
        };
        let job = why.map(|why| monitor_over_limit_job(monitor_id, &why.to_string()));
        if let Err(error) = self.take_in_check(cache, check, job).await {
            tracing::warn!(%monitor_id, %error, "could not remember whether a monitor is over a limit");
        }
    }

    /// Takes in one check. `job` tells the owners what it did not judge, if there is anything.
    async fn take_in_check(
        &self,
        cache: &dyn CacheBackend,
        check: CheckOfStep<'_>,
        job: Option<EnqueueJob>,
    ) -> Result<(), CacheError> {
        let CheckOfStep {
            key,
            step_id,
            steps,
            now,
        } = check;
        let kept = cache.get(&key).await?;
        if kept.is_none() && job.is_none() {
            return Ok(());
        }
        let mut not_judged: NotJudged = kept
            .and_then(|kept| serde_json::from_str(&kept).ok())
            .unwrap_or_default();
        not_judged
            .since
            .retain(|step_id, _| steps.contains(step_id));

        let is_time = not_judged.take_in(step_id, job.is_some(), now.timestamp_millis());
        if let Some(job) = job.filter(|_| is_time) {
            match PgJobQueue::new(self.pool.clone()).enqueue(&job).await {
                Ok(_) => not_judged.are_owners_told = true,
                Err(error) => {
                    tracing::error!(key, %error, "could not have the owners of a monitor told what of it is not judged");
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

    /// Says in the log of a monitor, once for each of its checks, that the one due at `due_at`
    /// still waits for memory. Without a cache nobody knows what was said before, and nothing is.
    pub(crate) async fn record_still_waits(
        &self,
        monitor_id: Uuid,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        let key = format!("{STILL_WAITS}:{monitor_id}");
        let due = due_at.to_rfc3339();
        let is_new = async {
            let said = cache.get(&key).await?;
            if said.as_deref() == Some(due.as_str()) {
                return Ok(false);
            }
            cache.set(&key, due.clone(), KEPT_FOR).await?;
            Ok::<bool, CacheError>(true)
        };
        match is_new.await {
            Ok(true) => {
                let summary = MonitorEvaluationSummary::still_waits(now, due_at);
                self.log_check_without_verdict(monitor_id, summary).await;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%monitor_id, %error, "could not remember that a check still waits");
            }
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
