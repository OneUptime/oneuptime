//! A monitor with several steps has the worst status that the last check of any of its steps leads
//! to (#18229). A check is of one step, so what each of them led to is kept for the next.

use super::kept_status::record_status_kept;
use super::*;
use crate::schedule::interval_in_ms;
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

/// Where that is kept: a key for each monitor with several steps.
pub(super) const NAMESPACE: &str = "monitor-status-of-steps";
/// A step that missed this many checks counts no more.
const CHECKS_TO_MISS: i64 = 3;
/// A step counts at least this long. The devices of a Network Device monitor are polled at times of
/// their own, the slowest once an hour.
const COUNTS_AT_LEAST_MS: i64 = CHECKS_TO_MISS * 60 * 60 * 1_000;
/// A check that leaves its step where it is, is written down once in this time.
const WRITTEN_EVERY_MS: i64 = 10 * 60 * 1_000;

/// What the last check of a step led its monitor to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LedTo {
    status_id: String,
    /// The name of the criteria that sets this status; `None` when none did, and it is the
    /// monitor's default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    criteria: Option<String>,
    checked_at: i64,
}

/// What each step of a monitor led to when it was checked last. Empty for a monitor with one step,
/// which every check decides by itself.
#[derive(Debug, Default)]
pub(super) struct StatusOfSteps {
    /// The ids of the steps, in their order.
    ids: Vec<String>,
    /// The id of the step that is judged now.
    judged: String,
    led_to: BTreeMap<String, LedTo>,
    counts_for_ms: i64,
    /// The place of each status in the project's list, in which the worst is the last.
    places: OnceCell<HashMap<Uuid, i32>>,
}

impl StatusOfSteps {
    /// The status that the last check of the judged step led to. `None` when that is not known: the
    /// step then stands where its monitor does.
    pub(super) fn of_judged_step(&self) -> Option<&str> {
        let led_to = self.led_to.get(&self.judged)?;
        Some(&led_to.status_id)
    }

    fn others(&self) -> impl Iterator<Item = (&String, &LedTo)> {
        let others = self.led_to.iter();
        others.filter(move |(id, _)| **id != self.judged)
    }
}

/// Another step of the monitor, which led it to a worse status than the judged one does.
#[derive(Debug)]
pub(super) struct WorseStep<'a> {
    /// Its place among the steps, the first of them 1.
    number: usize,
    led_to: &'a LedTo,
}

impl WorseStep<'_> {
    pub(super) fn status_id(&self) -> &str {
        &self.led_to.status_id
    }

    /// Why the monitor takes this status at a check of another step.
    pub(super) fn root_cause(&self) -> String {
        let escaped = |name: &str| FeedMarkdown::join(&[MarkdownArg::Text(name)], "").into_string();
        let found = self.last_check(escaped);
        format!("The step that was in a worse status is better now. The monitor takes the worst status of its other steps: {found}.")
    }

    /// Says in the evaluation that the monitor keeps its status, and which step it has it from.
    pub(super) fn record_kept(&self, summary: &mut MonitorEvaluationSummary, now: DateTime<Utc>) {
        let found = self.last_check(str::to_string);
        let message = format!(
            "The monitor keeps its status: it has the worst status of all its steps, and {found}."
        );
        record_status_kept(summary, message, now);
    }

    /// What the last check of the step found, with the name of the criteria as `written`.
    fn last_check(&self, written: impl Fn(&str) -> String) -> String {
        let number = self.number;
        let met = match &self.led_to.criteria {
            Some(name) => format!("\"{}\"", written(name)),
            None => "no criteria that changes the status".to_string(),
        };
        format!("step {number} met {met} when it was last checked")
    }
}

/// The ids of the steps, in their order. One without an id cannot be told from the others: what it
/// leads to is not kept.
fn ids_of_steps(steps: &Value) -> Vec<String> {
    let steps = steps.pointer("/value/monitorStepsInstanceArray");
    let steps = steps.and_then(Value::as_array).into_iter().flatten();
    let ids = steps.map(|step| stored_id(step.pointer("/value/id")).unwrap_or_default());
    ids.collect()
}

fn key_of(monitor_id: Uuid) -> String {
    format!("{NAMESPACE}-{monitor_id}")
}

/// The place of a status in its project's list; `None` when the project does not have it.
fn place_of(places: &HashMap<Uuid, i32>, status_id: &str) -> Option<i32> {
    places.get(&Uuid::parse_str(status_id).ok()?).copied()
}

impl PgMonitorEvaluator {
    /// What the steps of `monitor`, which is in the status `current`, led to before this check of
    /// `step`. The check is written down as one of its step, whatever it finds: what the step led
    /// to counts on until a check leads it elsewhere. A read that fails fails the check, and it is
    /// tried again: without the other steps the monitor would come back on the first that is well.
    pub(super) async fn read_status_of_steps(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        step: &Map<String, Value>,
        current: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<StatusOfSteps, EvaluationError> {
        let ids = ids_of_steps(&monitor.steps);
        if ids.len() < 2 {
            return Ok(StatusOfSteps::default());
        }
        let kept = self.series_behind_status.get(&key_of(monitor_id)).await;
        let kept = kept.map_err(|error| {
            EvaluationError::Telemetry(format!("the status of its steps: {error}"))
        })?;
        let mut led_to: BTreeMap<String, LedTo> = kept.map_or_else(BTreeMap::new, |kept| {
            serde_json::from_str(&kept).unwrap_or_else(|error| {
                tracing::warn!(%monitor_id, %error, "the status of a monitor's steps cannot be read");
                BTreeMap::new()
            })
        });

        let interval = monitor.monitoring_interval.as_deref();
        let interval_ms = interval.and_then(|interval| interval_in_ms(interval, now));
        let counts_for_ms = interval_ms.map_or(COUNTS_AT_LEAST_MS, |interval_ms| {
            COUNTS_AT_LEAST_MS.max(CHECKS_TO_MISS * interval_ms)
        });
        let now_ms = now.timestamp_millis();
        led_to.retain(|id, step| ids.contains(id) && now_ms - step.checked_at < counts_for_ms);

        // By its checks the monitor is never better off than one of its steps: somebody gave it
        // back since, as with an incident that is resolved by hand. Such a step counts again from
        // its next check on.
        let known = led_to.len();
        let places = OnceCell::new();
        let has_its_status = |step: &LedTo| same_id(current, &step.status_id);
        if !led_to.values().all(has_its_status) {
            let places = self.places_of(&places, monitor.project_id).await?;
            let present = current.and_then(|current| place_of(places, current));
            led_to.retain(|_, step| {
                let place = place_of(places, &step.status_id);
                place.is_some() && place <= present
            });
        }

        let judged = stored_id(step.get("id")).unwrap_or_default();
        let mut is_changed = led_to.len() < known;
        if let Some(own) = led_to.get_mut(&judged) {
            if now_ms - own.checked_at >= WRITTEN_EVERY_MS {
                own.checked_at = now_ms;
                is_changed = true;
            }
        }
        if is_changed {
            self.keep_status_of_steps(monitor_id, &led_to, counts_for_ms)
                .await;
        }
        Ok(StatusOfSteps {
            ids,
            judged,
            led_to,
            counts_for_ms,
            places,
        })
    }

    /// Keeps that the check leads its step to `status`, by the criteria that sets it or by none.
    pub(super) async fn keep_status_of_step(
        &self,
        judged: &Judged<'_>,
        status: &str,
        criteria: Option<&Map<String, Value>>,
    ) {
        let steps = &judged.status_of_steps;
        if steps.judged.is_empty() {
            return;
        }
        let name = criteria.and_then(|criteria| criteria.get("name"));
        let led_to = LedTo {
            status_id: status.to_string(),
            criteria: name.and_then(Value::as_str).map(str::to_string),
            checked_at: judged.now.timestamp_millis(),
        };
        let known = steps.led_to.get(&steps.judged);
        let is_kept = known.is_some_and(|known| {
            known.status_id == led_to.status_id
                && known.criteria == led_to.criteria
                && led_to.checked_at - known.checked_at < WRITTEN_EVERY_MS
        });
        if !is_kept {
            let mut all = steps.led_to.clone();
            all.insert(steps.judged.clone(), led_to);
            self.keep_status_of_steps(judged.monitor_id, &all, steps.counts_for_ms)
                .await;
        }
    }

    /// The step that led the monitor to a worse status than `status`, to which the judged one
    /// leads; of several the one with the worst.
    pub(super) async fn worse_step<'j>(
        &self,
        judged: &'j Judged<'_>,
        status: &str,
    ) -> Result<Option<WorseStep<'j>>, EvaluationError> {
        let steps = &judged.status_of_steps;
        let mut others = steps.others();
        if others.all(|(_, other)| same_id(Some(status), &other.status_id)) {
            return Ok(None);
        }
        let project_id = judged.monitor.project_id;
        let places = self.places_of(&steps.places, project_id).await?;
        let Some(place) = place_of(places, status) else {
            return Ok(None);
        };
        let worst = steps
            .others()
            .filter_map(|(id, other)| Some((place_of(places, &other.status_id)?, id, other)))
            .filter(|(other, ..)| *other > place)
            .max_by_key(|(other, ..)| *other);
        Ok(worst.map(|(_, id, led_to)| WorseStep {
            number: steps.ids.iter().take_while(|one| *one != id).count() + 1,
            led_to,
        }))
    }

    /// The place of each status in the project's list, read once for a check.
    async fn places_of<'s>(
        &self,
        places: &'s OnceCell<HashMap<Uuid, i32>>,
        project_id: Uuid,
    ) -> Result<&'s HashMap<Uuid, i32>, EvaluationError> {
        places
            .get_or_try_init(|| async {
                let places: Vec<(Uuid, i32)> = sqlx::query_as(
                    r#"SELECT "_id", "priority" FROM "MonitorStatus"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_all(&self.pool)
                .await?;
                Ok::<_, EvaluationError>(places.into_iter().collect())
            })
            .await
    }

    /// What cannot be kept is only logged: the check counts all the same.
    async fn keep_status_of_steps(
        &self,
        monitor_id: Uuid,
        led_to: &BTreeMap<String, LedTo>,
        counts_for_ms: i64,
    ) {
        let key = key_of(monitor_id);
        let led_to = json!(led_to).to_string();
        let kept_for = Duration::from_millis(counts_for_ms.unsigned_abs());
        if let Err(error) = self.series_behind_status.set(&key, led_to, kept_for).await {
            tracing::warn!(%monitor_id, %error, "the status of a monitor's steps could not be kept");
        }
    }
}
