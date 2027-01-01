//! The SNMP traps that wait to be judged (`SnmpTrapPendingStore.ts`,
//! `ProcessCoalescedProbeIngest.ts`).
//!
//! A trap says what happened, not how things are, so none is skipped for a newer one, and "down"
//! is judged before the "up" that followed it. The traps that a probe has from one address wait in
//! a list of their own ([`ou_jobs::ListItems`]), and one job at a time works through it, on
//! whichever server. A trap that could not be judged stays first until it was, or is given up
//! ([`crate::tries`]). So does one whose sender may be a device that was added by a DNS name for
//! which nobody answered yet ([`crate::device_names`]).

use crate::device_names::DeviceNames;
use crate::evaluator::{EvaluationError, PgMonitorEvaluator};
use crate::records::MessageKey;
use crate::requests_at_once::ROOM_WITHIN;
use crate::snmp_trap_routing::{
    file_snmp_trap, judge_snmp_trap, trap_of_device, SenderSearch, Senders, SnmpTrapHistory,
    TrapEvaluation,
};
use crate::tries::wait_for_next_try;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::js;
use ou_jobs::{list_job, list_of_job, FirstInList, JobError, ListItem, ListItems, PgJobQueue};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// The queue of the jobs that work through the senders' lists.
pub const SNMP_TRAP_LISTS_QUEUE: &str = "probe-snmp-trap-list";

/// The queue on which earlier releases gave each trap a job of its own.
const SINGLE_TRAPS_QUEUE: &str = "probe-snmp-trap";

/// The most traps of one sender that wait (`MAX_PENDING_TRAPS_PER_SENDER`).
pub const MAX_WAITING_TRAPS_PER_SENDER: u32 = 10_000;

/// The most traps a job works through before it queues again behind the other senders'
/// (`MAX_TRAPS_PER_JOB`).
const MAX_TRAPS_PER_JOB: usize = 500;

/// How long a job goes on before it queues again. A server that stops gives its jobs longer.
const JOB_WORKS_FOR: Duration = Duration::from_secs(20);

/// How often a trap is begun that is never finished: its server ended each time.
const MOST_UNFINISHED_TRIES: i32 = 3;

/// How soon a trap is tried again whose monitor is busy with another check.
const BUSY_MONITOR_TRIED_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// How old a trap may be to wait for a busy monitor without that counting as a failure: in an
/// outage one monitor may have the traps of many devices to judge, one after the other.
const WAITS_FOR_BUSY_MONITOR: chrono::Duration = chrono::Duration::minutes(10);

/// How long the devices found for a sender hold for its next traps while another device may be
/// found as well, once somebody answers for its DNS name.
const UNSURE_SENDERS_HOLD_FOR: Duration = Duration::from_secs(5);

/// How soon, and how late, a trap is tried again that waits for the name of a device: each time
/// after half as long as it waited already.
const NAMES_ARE_TRIED_AGAIN_AFTER: [Duration; 2] =
    [Duration::from_secs(2), Duration::from_secs(30)];

/// The longest sender a list is named by.
const MAX_SENDER_LENGTH: usize = 100;

/// The traps a probe sent, by the list each waits in, in the order they came. What is no object is
/// no trap.
pub fn traps_by_sender<'a>(
    probe_id: &str,
    traps: impl IntoIterator<Item = &'a Value>,
) -> Vec<ListItems> {
    let mut lists: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for trap in traps.into_iter().filter(|trap| trap.is_object()) {
        let sender = trap.get("sourceIpAddress").and_then(Value::as_str);
        let sender: String = js::utf16_prefix(sender.unwrap_or_default().trim(), MAX_SENDER_LENGTH)
            .chars()
            .filter(|letter| !letter.is_control())
            .collect();
        lists
            .entry(format!("{probe_id}/{sender}"))
            .or_default()
            .push(json!({ "probeId": probe_id, "snmpTrap": trap }));
    }
    lists
        .into_iter()
        .map(|(list, items)| ListItems { list, items })
        .collect()
}

/// Says in the log which senders had more than [`MAX_WAITING_TRAPS_PER_SENDER`] waiting, and how
/// many of their oldest were dropped.
pub fn say_dropped_traps(dropped: &[(String, u64)]) {
    for (list, count) in dropped {
        let (probe_id, sender) = list.split_once('/').unwrap_or(("", list));
        let were = if *count == 1 { "was" } else { "were" };
        tracing::warn!(
            "SNMP traps from {sender} via probe {probe_id}: more than {MAX_WAITING_TRAPS_PER_SENDER} are waiting to be processed, so the oldest {count} {were} dropped."
        );
    }
}

/// A trap in its sender's list.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaitingTrap {
    probe_id: Uuid,
    snmp_trap: Value,
    /// What it is still to be judged by. None until it is filed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evaluations: Option<Vec<WaitingEvaluation>>,
    /// How often it could not be filed.
    #[serde(default)]
    failures: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct WaitingEvaluation {
    #[serde(flatten)]
    by: TrapEvaluation,
    failures: u64,
}

impl WaitingTrap {
    fn text(&self, key: &str) -> &str {
        let text = self.snmp_trap.get(key).and_then(Value::as_str);
        text.unwrap_or_default()
    }

    /// "SNMP trap 1.3.6.1.6.3.1.1.5.3 from Core Switch (192.0.2.1) via probe ...".
    fn in_words(&self, device: Option<&str>) -> String {
        let (oid, address) = (self.text("trapOid"), self.text("sourceIpAddress"));
        let sender = match device.filter(|name| !name.trim().is_empty() && *name != address) {
            Some(name) => format!("{name} ({address})"),
            None => address.to_string(),
        };
        format!("SNMP trap {oid} from {sender} via probe {}", self.probe_id)
    }

    fn payload(&self) -> Value {
        json!(self)
    }
}

/// What tells a trap, which waits as `item`, from every other that is judged by the same step for
/// the same device: what it opens is opened once, however often it is judged.
fn key_of(item: &ListItem, by: &TrapEvaluation) -> MessageKey {
    let came = item.created_at.timestamp_micros();
    let trap = json!([item.id, came, by.monitor_step_id, by.network_device_id]);
    MessageKey::of(&by.monitor_id.to_string(), &trap.to_string())
}

/// The devices at the address of a list's sender, read once for many of its traps.
struct KnownSenders {
    senders: Senders,
    read_at: Instant,
}

impl KnownSenders {
    /// Whether they hold for one more trap.
    fn hold(&self) -> bool {
        !self.senders.may_be_more || self.read_at.elapsed() < UNSURE_SENDERS_HOLD_FOR
    }
}

/// Judges the traps that wait.
#[derive(Clone)]
pub struct WaitingSnmpTraps {
    pool: PgPool,
    history: Option<SnmpTrapHistory>,
    evaluator: PgMonitorEvaluator,
    queue: PgJobQueue,
    names: Arc<DeviceNames>,
}

impl fmt::Debug for WaitingSnmpTraps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaitingSnmpTraps").finish_non_exhaustive()
    }
}

impl WaitingSnmpTraps {
    /// Traps are kept in `history`, unless this server takes no telemetry.
    pub fn new(
        pool: PgPool,
        history: Option<SnmpTrapHistory>,
        evaluator: PgMonitorEvaluator,
    ) -> Self {
        Self {
            queue: PgJobQueue::new(pool.clone()),
            pool,
            history,
            evaluator,
            names: DeviceNames::of_this_server(),
        }
    }

    /// The same, which finds the devices that were added by a DNS name as `names` says.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_names(self, names: Arc<DeviceNames>) -> Self {
        Self { names, ..self }
    }

    /// Has `runtime` judge the traps that wait, and those an earlier release queued.
    pub fn register(self, runtime: &WorkerRuntime) {
        let queue = self.queue.clone();
        let handlers: [(&'static str, Arc<dyn WorkerJobHandler>); 2] = [
            (SNMP_TRAP_LISTS_QUEUE, Arc::new(self)),
            (SINGLE_TRAPS_QUEUE, Arc::new(SingleTraps { queue })),
        ];
        for (name, handler) in handlers {
            // The time any job has: a list is worked at for JOB_WORKS_FOR, then queued again.
            runtime.dictionary().register_handler(name, None, handler);
            runtime.also_work_raw_queue(name, QueueName::MonitorIngest, name);
        }
    }

    /// Works through the traps of `list`, the oldest first. Its job is queued again when some are
    /// left: at once when it worked long enough, or when the first of them is to be tried again.
    async fn judge(&self, list: &str) -> Result<(), JobError> {
        let until = Instant::now() + JOB_WORKS_FOR;
        let mut senders = None;
        let mut wait = Duration::ZERO;
        for _ in 0..MAX_TRAPS_PER_JOB {
            match self
                .queue
                .take_first_in_list(SNMP_TRAP_LISTS_QUEUE, list)
                .await?
            {
                FirstInList::Nothing => return Ok(()),
                FirstInList::NotYet(not_for) => {
                    wait = not_for;
                    break;
                }
                FirstInList::Taken(item) => {
                    if let Some(not_for) = self.judge_first(item, &mut senders, until).await? {
                        wait = not_for;
                        break;
                    }
                }
            }
            if Instant::now() >= until {
                break;
            }
        }
        self.queue
            .enqueue(&list_job(SNMP_TRAP_LISTS_QUEUE, list, wait))
            .await?;
        Ok(())
    }

    /// Judges the first trap of a list. None when it is done with; else for how long it, and so
    /// its sender's others, wait.
    async fn judge_first(
        &self,
        item: ListItem,
        senders: &mut Option<KnownSenders>,
        until: Instant,
    ) -> Result<Option<Duration>, JobError> {
        let mut trap: WaitingTrap = match serde_json::from_value(item.payload.clone()) {
            Ok(trap) => trap,
            Err(error) => {
                tracing::warn!("An SNMP trap that waited is not readable. It is dropped: {error}");
                return self.done(&item).await;
            }
        };
        if item.attempts > MOST_UNFINISHED_TRIES {
            let error =
                format!("It was begun {MOST_UNFINISHED_TRIES} times and was never finished.");
            tracing::error!("{}: giving up on it. {error}", trap.in_words(None));
            for evaluation in trap.evaluations.iter().flatten() {
                let monitor_id = Some(evaluation.by.monitor_id);
                self.evaluator.give_up_message(monitor_id, &error).await?;
            }
            return self.done(&item).await;
        }
        let evaluations = match trap.evaluations.take() {
            Some(evaluations) => evaluations,
            None => match self.file(&trap, senders).await {
                Ok(None) => return self.wait_for_names(&item, &trap).await,
                Ok(Some(evaluations)) if evaluations.is_empty() => return self.done(&item).await,
                Ok(Some(evaluations)) => {
                    // Kept at once: a server that stops now leaves a trap that is filed.
                    trap.evaluations = Some(evaluations);
                    self.queue
                        .try_again_in_list(item.id, &trap.payload(), item.attempts, Duration::ZERO)
                        .await?;
                    trap.evaluations.take().unwrap_or_default()
                }
                Err(error) => return self.not_filed(&item, trap, &error).await,
            },
        };
        let (left, wait) = self.judge_by(&item, &trap, evaluations, until).await?;
        if left.is_empty() {
            return self.done(&item).await;
        }
        trap.evaluations = Some(left);
        self.queue
            .try_again_in_list(item.id, &trap.payload(), 0, wait)
            .await?;
        Ok(Some(wait))
    }

    /// Files a trap in the history and finds what it is to be judged by. None, and it is not
    /// filed, when no device is at its sender's address but one may be yet, by its DNS name.
    async fn file(
        &self,
        trap: &WaitingTrap,
        senders: &mut Option<KnownSenders>,
    ) -> Result<Option<Vec<WaitingEvaluation>>, sqlx::Error> {
        let known = match senders {
            Some(known) if known.hold() => known,
            _ => {
                let names = Arc::clone(&self.names);
                let search = SenderSearch::new(&self.pool, names, trap.probe_id);
                senders.insert(KnownSenders {
                    senders: search.at(trap.text("sourceIpAddress")).await?,
                    read_at: Instant::now(),
                })
            }
        };
        let Senders {
            devices,
            may_be_more,
        } = &known.senders;
        if *may_be_more && devices.is_empty() {
            return Ok(None);
        }
        let filed = file_snmp_trap(
            &self.pool,
            self.history.as_ref(),
            trap.probe_id,
            devices,
            &trap.snmp_trap,
        )
        .await?;
        let waiting = |by| WaitingEvaluation { by, failures: 0 };
        Ok(Some(filed.evaluations.into_iter().map(waiting).collect()))
    }

    /// A trap whose sender may be a device with a DNS name that nobody answered for yet.
    async fn wait_for_names(
        &self,
        item: &ListItem,
        trap: &WaitingTrap,
    ) -> Result<Option<Duration>, JobError> {
        let waited = (Utc::now() - item.created_at).to_std().unwrap_or_default();
        let [soonest, latest] = NAMES_ARE_TRIED_AGAIN_AFTER;
        let wait = (waited / 2).clamp(soonest, latest);
        tracing::debug!(
            "{} waits {wait:?}: no device has the address, and the DNS name of one was not answered yet.",
            trap.in_words(None)
        );
        self.queue
            .try_again_in_list(item.id, &trap.payload(), 0, wait)
            .await?;
        Ok(Some(wait))
    }

    /// Judges a trap, which waits as `item`, by each of `evaluations`: what is left of them, and
    /// for how long it waits.
    async fn judge_by(
        &self,
        item: &ListItem,
        trap: &WaitingTrap,
        evaluations: Vec<WaitingEvaluation>,
        until: Instant,
    ) -> Result<(Vec<WaitingEvaluation>, Duration), JobError> {
        let received_at: DateTime<Utc> = item.created_at;
        let is_young = Utc::now() - received_at < WAITS_FOR_BUSY_MONITOR;
        let mut left = Vec::new();
        let mut wait = Duration::ZERO;
        let mut of_devices: HashMap<Uuid, Value> = HashMap::new();
        for mut evaluation in evaluations {
            if Instant::now() >= until {
                left.push(evaluation);
                continue;
            }
            let device_id = evaluation.by.network_device_id;
            let of_device = match of_devices.entry(device_id) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => {
                    new.insert(trap_of_device(&self.pool, device_id, &trap.snmp_trap).await)
                }
            };
            let evaluator = self
                .evaluator
                .of_message(Some(key_of(item, &evaluation.by)));
            let judged = judge_snmp_trap(
                &evaluator,
                trap.probe_id,
                of_device,
                received_at,
                &evaluation.by,
            )
            .await;
            let Err(error) = judged else {
                continue;
            };
            let is_busy = matches!(error, EvaluationError::Locked(_));
            // It did not fail: others take the memory that the monitor's settings need, or its time.
            let waits_for = match error {
                EvaluationError::NoRoom(_) => Some(ROOM_WITHIN),
                _ => (is_young && is_busy).then_some(BUSY_MONITOR_TRIED_AGAIN_AFTER),
            };
            if let Some(not_for) = waits_for {
                wait = wait.max(not_for);
                left.push(evaluation);
                continue;
            }
            evaluation.failures += 1;
            let words = trap.in_words(Some(&evaluation.by.network_device_name));
            let (monitor_id, failures) = (evaluation.by.monitor_id, evaluation.failures);
            // A monitor that is still busy was waited for already.
            let may_pass = !is_busy && error.may_pass();
            let Some(not_for) = wait_for_next_try(failures, may_pass) else {
                tracing::error!(
                    "{words} could not be judged by monitor {monitor_id} in {failures} tries; giving up on it: {error}"
                );
                self.evaluator
                    .give_up_message(Some(monitor_id), &error.to_string())
                    .await?;
                continue;
            };
            tracing::warn!(
                "{words} could not be judged by monitor {monitor_id}, and is tried again in {not_for:?}: {error}"
            );
            wait = wait.max(not_for);
            left.push(evaluation);
        }
        Ok((left, wait))
    }

    /// A trap whose devices or monitors could not be read.
    async fn not_filed(
        &self,
        item: &ListItem,
        mut trap: WaitingTrap,
        error: &sqlx::Error,
    ) -> Result<Option<Duration>, JobError> {
        let words = trap.in_words(None);
        trap.failures += 1;
        let Some(wait) = wait_for_next_try(trap.failures, ou_jobs::may_pass(error)) else {
            tracing::error!(
                "{words} could not be processed in {} tries; giving up on it: {error}",
                trap.failures
            );
            return self.done(item).await;
        };
        tracing::warn!("{words} could not be processed, and is tried again in {wait:?}: {error}");
        self.queue
            .try_again_in_list(item.id, &trap.payload(), 0, wait)
            .await?;
        Ok(Some(wait))
    }

    async fn done(&self, item: &ListItem) -> Result<Option<Duration>, JobError> {
        self.queue.remove_from_list(item.id).await?;
        Ok(None)
    }
}

#[async_trait]
impl WorkerJobHandler for WaitingSnmpTraps {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let Some(list) = list_of_job(&ctx.payload) else {
            return Ok(());
        };
        let judged = self.judge(list).await;
        judged.map_err(|error| HandlerError::caused_by(&error))
    }
}

/// Puts each trap that a server of an earlier release queued in the list of its sender.
#[derive(Debug)]
struct SingleTraps {
    queue: PgJobQueue,
}

#[async_trait]
impl WorkerJobHandler for SingleTraps {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let Some(probe_id) = ctx.payload.get("probeId").and_then(Value::as_str) else {
            return Ok(());
        };
        let lists = traps_by_sender(probe_id, ctx.payload.get("snmpTrap"));
        let dropped = self
            .queue
            .push_to_lists(SNMP_TRAP_LISTS_QUEUE, &lists, MAX_WAITING_TRAPS_PER_SENDER)
            .await
            .map_err(|error| HandlerError::caused_by(&error))?;
        say_dropped_traps(&dropped);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traps_wait_in_the_order_they_came_each_senders_in_a_list() {
        let trap = |address: Value, id: u32| json!({ "sourceIpAddress": address, "id": id });
        let traps = [
            trap(json!("192.0.2.1"), 1),
            trap(json!("192.0.2.2"), 2),
            trap(json!(" 192.0.2.1 "), 3),
            trap(json!(null), 4),
            trap(json!("192.0.2.1"), 5),
            trap(json!(format!("{}\u{0}", "x".repeat(300))), 6),
            json!("no trap"),
        ];
        let ids: Vec<(String, Vec<Value>)> = traps_by_sender("probe-1", &traps)
            .into_iter()
            .map(|list| {
                let ids = list.items.iter().map(|item| {
                    assert_eq!(item["probeId"], "probe-1");
                    item["snmpTrap"]["id"].clone()
                });
                (list.list, ids.collect())
            })
            .collect();
        assert_eq!(
            ids,
            [
                ("probe-1/".to_string(), vec![json!(4)]),
                (
                    "probe-1/192.0.2.1".to_string(),
                    vec![json!(1), json!(3), json!(5)]
                ),
                ("probe-1/192.0.2.2".to_string(), vec![json!(2)]),
                (format!("probe-1/{}", "x".repeat(100)), vec![json!(6)]),
            ]
        );
        assert_eq!(traps_by_sender("probe-1", &[]), []);
    }
}
