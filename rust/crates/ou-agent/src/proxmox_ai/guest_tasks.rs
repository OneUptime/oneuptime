//! Who or what stopped the guests of a cluster (Node's `ProxmoxGuestTasks`). The collector's
//! metrics say that a guest is stopped, never why: its task log does. Every few minutes the
//! agent reads the log of each stopped guest and sends OneUptime its last start, stop, shutdown,
//! hibernation or restore, as a gauge.
//!
//! - It reads with the collector's token when there is one: a token that may audit the cluster
//!   sees everybody's tasks, any other only its own user's.
//! - A guest whose log cannot be read is left out and read again in the next round, so that
//!   what OneUptime knows of it stays. That a log holds no such task is said only of one that
//!   was read to its end.
//! - A problem is said once while it lasts, and once that it is over.

use super::connection::PveConnection;
use super::run::{trust_of, PveEnvelope, PveRuntime};
use crate::ai_agent::stopped;
use crate::direct_http::Trust;
use crate::otlp::OtlpExporter;
use crate::resource_ai::ResourceAiConfig;
use chrono::{DateTime, Utc};
use ou_config::js_json::JsValue;
use ou_config::EnvSource;
use ou_resource_policy::proxmox::{ProxmoxApiMethod, ProxmoxApiRequest};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tracing::{info, warn};

/// At most this many guests are read in a round. The next one goes on after them.
const GUESTS_PER_ROUND: usize = 100;

/// How many of a guest's newest tasks are read: as a rule enough to reach its last start or
/// stop.
const TASKS_PER_GUEST: usize = 25;

/// How long a node may take for one answer.
const READ_LIMIT: Duration = Duration::from_secs(15);

/// The tasks that start a guest, stop it, or do both, and those that restore it from a backup,
/// which leaves it stopped.
const POWER_TASKS: [&str; 14] = [
    "qmstart",
    "qmreboot",
    "vzstart",
    "vzreboot",
    "hastart",
    "qmstop",
    "qmshutdown",
    "qmsuspend",
    "vzstop",
    "vzshutdown",
    "hastop",
    "hashutdown",
    "qmrestore",
    "vzrestore",
];

/// What somebody asks the HA manager for.
const HA_STOPS: [&str; 2] = ["hastop", "hashutdown"];

/// The stops the HA manager then runs, as [`HA_USER`].
const LOCAL_STOPS: [&str; 4] = ["qmstop", "qmshutdown", "vzstop", "vzshutdown"];
const HA_USER: &str = "root@pam";

/// How many seconds after a request the HA manager may begin the stop. It acts on its next
/// round, seconds later: a stop by root@pam long after a request is another one.
const HA_REQUEST_WINDOW: f64 = 600.0;

/// What a problem of the API's begins with.
const COULD_NOT_READ: &str = "Could not read the guests' task log: ";

/// What went wrong, as the log says it.
#[derive(Debug, Clone)]
struct Problem {
    text: String,
    /// What it has in common with the same problem at another guest and in another round.
    kind: String,
}

impl Problem {
    fn new(text: String) -> Self {
        let kind = text.clone();
        Self { text, kind }
    }

    /// The same problem with `lead` before it.
    fn after(self, lead: &str) -> Self {
        Self {
            text: format!("{lead}{}", self.text),
            kind: format!("{lead}{}", self.kind),
        }
    }
}

/// A text of the API's, without the space around it.
fn text_of<'v>(entry: &'v JsValue, name: &str) -> Option<&'v str> {
    entry.get(name)?.as_str().map(str::trim)
}

/// A number of the API's, which writes some as text.
fn number_of(entry: &JsValue, name: &str) -> Option<f64> {
    let number: f64 = match entry.get(name)? {
        JsValue::Number(number) => *number,
        JsValue::String(text) => text.trim().parse().ok()?,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// A stopped guest, as the cluster lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoppedGuest {
    /// `qemu` or `lxc`.
    kind: &'static str,
    vmid: String,
    node: String,
}

impl StoppedGuest {
    /// The guest of an entry that is one and is stopped. A template never runs.
    fn of(entry: &JsValue) -> Option<Self> {
        let kind = match text_of(entry, "type")? {
            "qemu" => "qemu",
            "lxc" => "lxc",
            _ => return None,
        };
        let vmid = number_of(entry, "vmid").filter(|vmid| *vmid >= 1.0 && vmid.fract() == 0.0)?;
        let node = text_of(entry, "node").filter(|node| !node.is_empty())?;
        let is_template = number_of(entry, "template") == Some(1.0);
        let is_stopped = text_of(entry, "status") == Some("stopped");
        (is_stopped && !is_template).then(|| Self {
            kind,
            vmid: vmid.to_string(),
            node: node.to_string(),
        })
    }
}

/// A finished task that started, stopped or restored a guest.
#[derive(Debug, Clone, Default, PartialEq)]
struct PowerTask {
    kind: String,
    user: String,
    /// "OK", "WARNINGS: 1", or what went wrong.
    status: String,
    node: String,
    /// When it began and when it ended, in Unix seconds.
    began: f64,
    ended: f64,
}

impl PowerTask {
    /// The task of an entry that is one. While a task runs it has no status: what it does to
    /// the guest is not known yet.
    fn of(entry: &JsValue) -> Option<Self> {
        let kind = text_of(entry, "type").filter(|kind| POWER_TASKS.contains(kind))?;
        let status = text_of(entry, "status")?;
        let moment = |name: &str| number_of(entry, name).filter(|at| *at > 0.0);
        let ended = moment("endtime").or_else(|| moment("starttime"))?;
        let text = |name: &str| text_of(entry, name).unwrap_or_default().to_string();
        Some(Self {
            kind: kind.to_string(),
            user: text("user"),
            status: status.to_string(),
            node: text("node"),
            began: moment("starttime").unwrap_or(ended),
            ended,
        })
    }
}

/// The newest task of a log that started, stopped or restored the guest
/// (`selectProxmoxGuestPowerTask`). A stop by root@pam can be the HA manager's, which carries
/// out what somebody asked it for right before: then it is that request, which names who asked.
fn last_power_task(log: &[JsValue]) -> Option<PowerTask> {
    let mut tasks: Vec<PowerTask> = log.iter().filter_map(PowerTask::of).collect();
    tasks.sort_by(|one, other| other.ended.total_cmp(&one.ended));
    let newest = tasks.first()?;
    if LOCAL_STOPS.contains(&newest.kind.as_str()) && newest.user == HA_USER {
        let request = tasks.iter().find(|task| {
            HA_STOPS.contains(&task.kind.as_str())
                && task.ended <= newest.began + 1.0
                && newest.began - task.began <= HA_REQUEST_WINDOW
        });
        if let Some(request) = request {
            return Some(request.clone());
        }
    }
    Some(newest.clone())
}

/// What a round found out about a guest.
#[derive(Debug, Clone)]
struct Reading {
    guest: StoppedGuest,
    /// `None`: its log holds no such task.
    task: Option<PowerTask>,
}

/// The readings as one OTLP request, a data point for each guest: named as the collector names
/// it, with the task beside it, on the cluster the collector reports.
fn metrics_of(
    cluster: &str,
    agent_version: &str,
    read_at: DateTime<Utc>,
    readings: &[Reading],
) -> Value {
    let text = |key: &str, value: &str| json!({"key": key, "value": {"stringValue": value}});
    let time = read_at
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .to_string();
    // How a log without such a task reads: empty texts, and no moment.
    let none = PowerTask::default();
    let points: Vec<Value> = readings
        .iter()
        .map(|Reading { guest, task }| {
            let task = task.as_ref().unwrap_or(&none);
            json!({
                "timeUnixNano": time,
                "asDouble": task.ended,
                "attributes": [
                    text("id", &format!("{}/{}", guest.kind, guest.vmid)),
                    text("pve.scope", "guest"),
                    text("pve.type", guest.kind),
                    text("pve.id", &guest.vmid),
                    text("node", &guest.node),
                    text("pve.task.type", &task.kind),
                    text("pve.task.user", &task.user),
                    text("pve.task.status", &task.status),
                    text("pve.task.node", &task.node),
                ],
            })
        })
        .collect();
    json!({
        "resourceMetrics": [{
            "resource": {
                "attributes": [
                    text("proxmox.cluster.name", cluster),
                    text("proxmox.report.source", "task-log"),
                ],
            },
            "scopeMetrics": [{
                "scope": {"name": "oneuptime-proxmox-guest-tasks", "version": agent_version},
                "metrics": [{
                    "name": "pve_guest_last_power_task",
                    "description": "When a Proxmox VE guest's last start, stop, shutdown, hibernation or restore task ended, in Unix seconds, with the task in its attributes; 0 when its task log holds none.",
                    "unit": "s",
                    "gauge": {"dataPoints": points},
                }],
            }],
        }],
    })
}

/// The guests of this round: from where the last one ended on, and at most
/// [`GUESTS_PER_ROUND`].
fn in_turn(mut guests: Vec<StoppedGuest>, next: &mut usize) -> Vec<StoppedGuest> {
    let Some(first) = next.checked_rem(guests.len()) else {
        return guests;
    };
    guests.rotate_left(first);
    guests.truncate(GUESTS_PER_ROUND);
    *next = first + guests.len();
    guests
}

/// A round's way to the API.
struct TaskLog<'a> {
    runtime: &'a PveRuntime,
    connection: PveConnection,
    trust: Trust,
}

impl TaskLog<'_> {
    /// The list that `path` holds.
    async fn list(&self, path: &str, params: &[(&str, &str)]) -> Result<Vec<JsValue>, Problem> {
        let owned = |(name, value): &(&str, &str)| (name.to_string(), value.to_string());
        let request = ProxmoxApiRequest {
            method: ProxmoxApiMethod::Get,
            path: path.to_string(),
            params: params.iter().map(owned).collect(),
            output_format: None,
        };
        let read = self
            .runtime
            .read(&self.connection, &self.trust, &request, READ_LIMIT);
        let (response, address) = read.await.map_err(Problem::new)?;
        let refused = |why: &str| Problem {
            text: format!("{address} {why}"),
            kind: why.to_string(),
        };
        if !(200..300).contains(&response.status) {
            let (status, reason) = (response.status, response.reason.trim());
            let why = format!("answered HTTP {status} {reason}");
            return Err(refused(why.trim_end()));
        }
        match PveEnvelope::of_success(&response).map(|envelope| envelope.data) {
            Some(JsValue::Array(list)) => Ok(list),
            _ if response.truncated => Err(refused("answered more than the agent reads")),
            _ => Err(refused("did not answer with a list")),
        }
    }

    /// The guest's last power task. `None` when none of its newest tasks is one and the log
    /// goes on behind them: what OneUptime knows of the guest still holds then.
    async fn last_task_of(&self, guest: &StoppedGuest) -> Result<Option<Reading>, Problem> {
        let path = format!("/nodes/{}/tasks", guest.node);
        let limit = TASKS_PER_GUEST.to_string();
        let params = [("vmid", guest.vmid.as_str()), ("limit", limit.as_str())];
        let log = self.list(&path, &params).await?;
        let task = last_power_task(&log);
        let is_known = task.is_some() || log.len() < TASKS_PER_GUEST;
        let guest = guest.clone();
        Ok(is_known.then_some(Reading { guest, task }))
    }

    /// The last power task of each of `guests`, in their order, read four at a time.
    async fn read(&self, guests: &[StoppedGuest]) -> Vec<Result<Option<Reading>, Problem>> {
        let waiting = Mutex::new(guests.iter().enumerate());
        let found = Mutex::new(Vec::with_capacity(guests.len()));
        let reader = || async {
            loop {
                let next = waiting.lock().next();
                let Some((place, guest)) = next else {
                    return;
                };
                let read = self.last_task_of(guest).await;
                found.lock().push((place, read));
            }
        };
        tokio::join!(reader(), reader(), reader(), reader());
        let mut found = found.into_inner();
        found.sort_by_key(|(place, _)| *place);
        found.into_iter().map(|(_, read)| read).collect()
    }
}

/// Reads the task log of a cluster's stopped guests round by round, and sends what it finds.
pub(crate) struct GuestTaskReporter {
    runtime: PveRuntime,
    env: Arc<EnvSource>,
    exporter: Arc<OtlpExporter>,
    /// The cluster as the collector names it.
    cluster: String,
    agent_version: String,
    /// Where the next round begins, in a cluster with more stopped guests than one round reads.
    next_guest: usize,
    /// The kind of the problem that was said last and still lasts.
    said: Option<String>,
}

impl GuestTaskReporter {
    pub(crate) fn new(
        config: &ResourceAiConfig,
        env: Arc<EnvSource>,
        exporter: Arc<OtlpExporter>,
    ) -> Self {
        let cluster = env.get_non_empty("PROXMOX_CLUSTER_NAME");
        Self {
            runtime: PveRuntime::real(config),
            cluster: cluster.unwrap_or_else(|| config.resource_identifier.clone()),
            agent_version: config.agent_version.clone(),
            env,
            exporter,
            next_guest: 0,
            said: None,
        }
    }

    /// Reads every `every` until the agent stops, whether it is registered yet or runs a
    /// command. A turn that passes during a round is left out.
    pub(crate) async fn run(mut self, every: Duration, mut stop: watch::Receiver<bool>) {
        tokio::select! {
            biased;
            () = stopped(&mut stop) => {}
            () = self.rounds(every) => {}
        }
    }

    async fn rounds(&mut self, every: Duration) {
        let mut turns = tokio::time::interval(every);
        turns.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            turns.tick().await;
            self.tick().await;
        }
    }

    /// One round, and what there is to say of it.
    async fn tick(&mut self) {
        let problem = self.round().await.err();
        let kind = problem.as_ref().map(|problem| problem.kind.clone());
        if kind == self.said {
            return;
        }
        match problem {
            Some(problem) => warn!("{}", problem.text),
            None => info!("Reading the guests' task log again."),
        }
        self.said = kind;
    }

    async fn round(&mut self) -> Result<(), Problem> {
        let connection = PveConnection::for_task_log(&self.env);
        let opened = connection.and_then(|connection| {
            let trust = trust_of(&connection)?;
            Ok((connection, trust))
        });
        let (connection, trust) = opened
            .map_err(|problem| Problem::new(problem).after("Not reading the guests' task log: "))?;
        let api = TaskLog {
            runtime: &self.runtime,
            connection,
            trust,
        };
        // What the readings say holds from here on: OneUptime leaves one out for a guest that
        // it has seen running since.
        let read_at = Utc::now();
        let listed = api.list("/cluster/resources", &[("type", "vm")]).await;
        let listed = listed.map_err(|problem| problem.after(COULD_NOT_READ))?;
        let all: Vec<StoppedGuest> = listed.iter().filter_map(StoppedGuest::of).collect();
        let guests = in_turn(all, &mut self.next_guest);

        let mut readings: Vec<Reading> = Vec::new();
        let mut problems: Vec<Problem> = Vec::new();
        for read in api.read(&guests).await {
            match read {
                Ok(reading) => readings.extend(reading),
                Err(problem) => problems.push(problem),
            }
        }
        if !readings.is_empty() {
            let metrics = metrics_of(&self.cluster, &self.agent_version, read_at, &readings);
            let sent = self
                .exporter
                .export_metrics(&metrics, readings.len() as u64);
            sent.await.map_err(|error| Problem {
                text: format!(
                    "Could not send the last tasks of the stopped guests to OneUptime: {error}"
                ),
                kind: "not sent".to_string(),
            })?;
        }
        let count_read = guests.len() - problems.len();
        let Some(first) = problems.into_iter().next() else {
            return Ok(());
        };
        if count_read == 0 {
            return Err(first.after(COULD_NOT_READ));
        }
        Err(Problem {
            text: format!("Read the task log of {count_read} of the {} stopped guests; the others are read again next round. The first that failed: {}", guests.len(), first.text),
            kind: format!("in part: {}", first.kind),
        })
    }
}

#[cfg(test)]
mod tests;
