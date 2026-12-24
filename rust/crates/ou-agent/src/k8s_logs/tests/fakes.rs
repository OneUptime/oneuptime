//! A cluster and a OneUptime in memory, for the tests of the log tailer.

use super::super::{K8sLogsCollector, Pace};
use super::{collector_ctx, serve, TestResult};
use crate::framework::{AgentResult, Collector};
use crate::health::HealthState;
use crate::otlp::OtlpExporterConfig;
use crate::test_support::joined;
use axum::body::Body;
use axum::extract::Query;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use flate2::read::GzDecoder;
use hyper::body::Frame;
use ou_config::EnvSource;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::io::Read;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// How long a test waits for something to happen before it fails.
const PATIENCE: Duration = Duration::from_secs(30);

/// Short waits, for tests.
pub(super) fn quick() -> Pace {
    Pace {
        first_pause: Duration::from_millis(20),
        longest_pause: Duration::from_millis(200),
        open_every: Duration::ZERO,
        node_os_retry: Duration::from_millis(50),
        export_pause: Duration::from_millis(20),
        ..Pace::default()
    }
}

/// Waits until `is_so` holds.
pub(super) async fn eventually(what: &str, is_so: impl Fn() -> bool) -> TestResult {
    let until = tokio::time::Instant::now() + PATIENCE;
    while !is_so() {
        if tokio::time::Instant::now() > until {
            return Err(format!("still not so: {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

/// Gives the tailer time to do what it should not do.
pub(super) async fn a_while() {
    tokio::time::sleep(Duration::from_millis(400)).await;
}

/// A moment as the kubelet writes it before a log line.
pub(super) fn stamp(nanos: i64) -> String {
    DateTime::from_timestamp_nanos(nanos).to_rfc3339_opts(SecondsFormat::Nanos, true)
}

/// A moment as the API gives it in a pod's status.
fn whole_second(nanos: i64) -> String {
    DateTime::from_timestamp_nanos(nanos).to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub(super) fn now_nanos() -> i64 {
    Utc::now().timestamp_nanos_opt().unwrap_or_default()
}

/// A body that is written while it is read.
struct WrittenBody(mpsc::Receiver<io::Result<Bytes>>);

impl hyper::body::Body for WrittenBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let piece = self.get_mut().0.poll_recv(cx);
        piece.map(|piece| piece.map(|piece| piece.map(Frame::data)))
    }
}

/// One run of a container.
#[derive(Debug, Default, Clone)]
struct FakeRun {
    lines: Vec<(i64, String)>,
    /// What stands at the end without a line's end.
    rest: Option<(i64, String)>,
    has_ended: bool,
    ended_at: i64,
    /// What the node says in the place of the rest of the log.
    words: Option<String>,
    /// How many long lines come before all others, a nanosecond apart from this moment on.
    long_lines: (usize, i64),
}

/// How the open logs end when they are cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cut {
    /// As if the container had ended.
    Clean,
    /// In the middle.
    Abrupt,
}

#[derive(Debug, Default)]
struct ClusterState {
    version: u64,
    /// The pods as the API tells of them, by name.
    pods: BTreeMap<String, Value>,
    changes: Vec<(u64, Value)>,
    /// Watches from before this version have expired.
    oldest_version: u64,
    /// The runs of each pod's container `c`, by the pod's name.
    runs: HashMap<String, Vec<FakeRun>>,
    nodes: HashMap<String, Vec<(u16, Value)>>,
    stuck_nodes: HashSet<String>,
    is_away: bool,
    cuts: Vec<Cut>,
    watches_ended: u64,
    requests: Vec<String>,
    /// Bytes of logs that were read from the nodes.
    log_bytes: usize,
}

/// A cluster whose API answers as an API server and the kubelets behind it do. Each pod has
/// one container, `c`.
#[derive(Clone)]
pub(super) struct FakeCluster {
    state: Arc<Mutex<ClusterState>>,
    changed: watch::Sender<()>,
    pub(super) base: String,
}

impl FakeCluster {
    pub(super) async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let mut cluster = Self {
            state: Arc::default(),
            changed: watch::Sender::new(()),
            base: String::new(),
        };
        let api = cluster.clone();
        let app = Router::new().fallback(move |uri: Uri, query: Query<HashMap<String, String>>| {
            let api = api.clone();
            async move { api.answer(&uri, &query.0).await }
        });
        cluster.base = format!("http://{}", serve(app).await?);
        Ok(cluster)
    }

    fn change<T>(&self, change: impl FnOnce(&mut ClusterState) -> T) -> T {
        let changed = change(&mut self.state.lock());
        self.changed.send_replace(());
        changed
    }

    /// Tells the API of a pod, new or changed.
    pub(super) fn put(&self, name: &str, edit: impl FnOnce(&mut Value)) {
        self.change(|state| {
            state.version += 1;
            let version = state.version;
            let is_new = !state.pods.contains_key(name);
            let pod = state.pods.entry(name.to_string()).or_insert_with(|| {
                json!({
                    "metadata": {"namespace": "app", "name": name, "uid": format!("uid-{name}")},
                    "spec": {"nodeName": "n1"},
                    "status": {},
                })
            });
            edit(pod);
            pod["metadata"]["resourceVersion"] = json!(version.to_string());
            let kind = if is_new { "ADDED" } else { "MODIFIED" };
            let change = json!({"type": kind, "object": pod.clone()});
            state.changes.push((version, change));
        });
    }

    /// Takes a pod away, its logs too.
    pub(super) fn delete(&self, name: &str) {
        self.change(|state| {
            state.version += 1;
            if let Some(mut pod) = state.pods.remove(name) {
                pod["metadata"]["resourceVersion"] = json!(state.version.to_string());
                let change = json!({"type": "DELETED", "object": pod});
                state.changes.push((state.version, change));
            }
        });
    }

    /// Starts the container of the pod `name` (again): its status and a new, empty log.
    pub(super) fn run(&self, name: &str) {
        self.run_untold(name);
        self.tell(name);
    }

    /// The same, but the API has not heard of it yet.
    pub(super) fn run_untold(&self, name: &str) {
        self.change(|state| {
            let runs = state.runs.entry(name.to_string()).or_default();
            runs.push(FakeRun::default());
        });
    }

    /// The container ends; it waits for its next start.
    pub(super) fn crash(&self, name: &str) {
        self.crash_untold(name);
        self.tell(name);
    }

    pub(super) fn crash_untold(&self, name: &str) {
        self.crash_at(name, now_nanos());
    }

    pub(super) fn crash_at(&self, name: &str, ended_at: i64) {
        self.with_run(name, |run| {
            run.has_ended = true;
            run.ended_at = ended_at;
        });
    }

    /// The container ends and is not started again.
    pub(super) fn complete(&self, name: &str) {
        self.crash_untold(name);
        let state = self.terminated(name, 1);
        let restarts = self.restarts(name);
        self.put(name, |pod| {
            pod["status"]["containerStatuses"] =
                json!([{"name": "c", "restartCount": restarts, "state": {"terminated": state}}]);
        });
    }

    /// Tells the API how it stands with the container of the pod `name`.
    pub(super) fn tell(&self, name: &str) {
        let restarts = self.restarts(name);
        let runs_now = self
            .state
            .lock()
            .runs
            .get(name)
            .and_then(|runs| runs.last())
            .is_some_and(|run| !run.has_ended);
        let status = if runs_now {
            json!({
                "name": "c",
                "restartCount": restarts,
                "started": true,
                "containerID": format!("containerd://{name}-{restarts}"),
                "state": {"running": {}},
                "lastState": self.last_state(name, 2),
            })
        } else {
            json!({
                "name": "c",
                "restartCount": restarts,
                "started": false,
                "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                "lastState": self.last_state(name, 1),
            })
        };
        self.put(name, |pod| {
            pod["status"]["containerStatuses"] = json!([status]);
        });
    }

    fn restarts(&self, name: &str) -> usize {
        let state = self.state.lock();
        state.runs.get(name).map_or(0, |runs| runs.len()).max(1) - 1
    }

    fn last_state(&self, name: &str, from_the_end: usize) -> Value {
        match self.terminated(name, from_the_end) {
            Value::Null => json!({}),
            terminated => json!({"terminated": terminated}),
        }
    }

    fn terminated(&self, name: &str, from_the_end: usize) -> Value {
        let state = self.state.lock();
        let runs = state.runs.get(name).map_or(&[][..], Vec::as_slice);
        let Some(index) = runs.len().checked_sub(from_the_end) else {
            return Value::Null;
        };
        json!({
            "exitCode": 1,
            "containerID": format!("containerd://{name}-{index}"),
            "finishedAt": whole_second(runs[index].ended_at),
        })
    }

    fn with_run(&self, name: &str, edit: impl FnOnce(&mut FakeRun)) {
        self.change(|state| {
            if let Some(run) = state.runs.get_mut(name).and_then(|runs| runs.last_mut()) {
                edit(run);
            }
        });
    }

    /// The container writes a line now.
    pub(super) fn write(&self, name: &str, line: &str) {
        self.write_at(name, now_nanos(), line);
    }

    pub(super) fn write_at(&self, name: &str, nanos: i64, line: &str) {
        self.with_run(name, |run| run.lines.push((nanos, line.to_string())));
    }

    /// The container writes something without a line's end.
    pub(super) fn write_rest(&self, name: &str, rest: &str) {
        self.with_run(name, |run| run.rest = Some((now_nanos(), rest.to_string())));
    }

    /// The run begins with that many lines of 64 KiB, written from `nanos` on.
    pub(super) fn write_long_lines(&self, name: &str, lines: usize, nanos: i64) {
        self.with_run(name, |run| run.long_lines = (lines, nanos));
    }

    /// The node ends the log with a word of its own, or does so no more.
    pub(super) fn node_says(&self, name: &str, words: Option<&str>) {
        self.with_run(name, |run| run.words = words.map(str::to_string));
    }

    /// The node begins a new log file: only what comes from now on is given.
    pub(super) fn rotate(&self, name: &str) {
        self.with_run(name, |run| run.lines.clear());
    }

    /// Changes what the API answers about a pod, without a word to those who watch.
    pub(super) fn edit_untold(&self, name: &str, edit: impl FnOnce(&mut Value)) {
        self.change(|state| state.pods.get_mut(name).map(edit));
    }

    pub(super) fn delete_untold(&self, name: &str) {
        self.change(|state| state.pods.remove(name));
    }

    /// Forgets the runs of a pod, as those of a new pod with the same name are others.
    pub(super) fn forget_runs(&self, name: &str) {
        self.change(|state| state.runs.remove(name));
    }

    /// Cuts all logs that are being read.
    pub(super) fn cut_logs(&self, how: Cut) {
        self.change(|state| state.cuts.push(how));
    }

    /// The API answers nothing any more, and all that is open is cut; or it is back.
    pub(super) fn be_away(&self, is_away: bool) {
        self.change(|state| {
            state.is_away = is_away;
            state.cuts.push(Cut::Abrupt);
            state.watches_ended += 1;
        });
    }

    /// What was changed until now cannot be watched any more.
    pub(super) fn expire_watches(&self) {
        self.change(|state| {
            state.oldest_version = state.version + 1;
            state.version += 1;
            state.watches_ended += 1;
        });
    }

    /// No log of this node is ever answered.
    pub(super) fn node_is_stuck(&self, node: &str) {
        self.state.lock().stuck_nodes.insert(node.to_string());
    }

    /// The answers to the questions for a node, the last one again and again.
    pub(super) fn node(&self, node: &str, answers: Vec<(u16, Value)>) {
        self.state.lock().nodes.insert(node.to_string(), answers);
    }

    /// The questions that hold `part`, in order.
    pub(super) fn asked(&self, part: &str) -> Vec<String> {
        let state = self.state.lock();
        let asked = state.requests.iter().filter(|uri| uri.contains(part));
        asked.cloned().collect()
    }

    pub(super) fn log_bytes(&self) -> usize {
        self.state.lock().log_bytes
    }

    async fn answer(&self, uri: &Uri, query: &HashMap<String, String>) -> Response {
        let is_away = {
            let mut state = self.state.lock();
            state.requests.push(uri.to_string());
            state.is_away
        };
        if is_away {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let path: Vec<&str> = uri.path().trim_matches('/').split('/').collect();
        match path.as_slice() {
            ["api", "v1", "pods"] if query.contains_key("watch") => self.watch(query),
            ["api", "v1", "pods"] => self.list(query),
            ["api", "v1", "nodes", node] => self.node_answer(node),
            ["api", "v1", "namespaces", _, "pods", name] => {
                match self.state.lock().pods.get(*name) {
                    Some(pod) => axum::Json(pod.clone()).into_response(),
                    None => not_found(name),
                }
            }
            ["api", "v1", "namespaces", _, "pods", name, "log"] => self.log(name, query).await,
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    /// Two pods a page, whatever is asked for.
    fn list(&self, query: &HashMap<String, String>) -> Response {
        let state = self.state.lock();
        let from: usize = query
            .get("continue")
            .and_then(|next| next.parse().ok())
            .unwrap_or(0);
        let items: Vec<Value> = state.pods.values().skip(from).take(2).cloned().collect();
        let next = if from + 2 < state.pods.len() {
            (from + 2).to_string()
        } else {
            String::new()
        };
        let metadata = json!({"resourceVersion": state.version.to_string(), "continue": next});
        axum::Json(json!({"metadata": metadata, "items": items})).into_response()
    }

    fn watch(&self, query: &HashMap<String, String>) -> Response {
        let mut from: u64 = query
            .get("resourceVersion")
            .and_then(|version| version.parse().ok())
            .unwrap_or(0);
        let (pieces, body) = mpsc::channel(64);
        let cluster = self.clone();
        let mut changed = self.changed.subscribe();
        let watches_ended = self.state.lock().watches_ended;
        tokio::spawn(async move {
            loop {
                changed.borrow_and_update();
                let (new, is_expired) = {
                    let state = cluster.state.lock();
                    if state.watches_ended != watches_ended {
                        return;
                    }
                    let new: Vec<_> = state
                        .changes
                        .iter()
                        .filter(|(version, _)| *version > from)
                        .cloned()
                        .collect();
                    (new, from < state.oldest_version)
                };
                if is_expired {
                    let status = json!({"kind": "Status", "code": 410, "message": "too old"});
                    let expired = json!({"type": "ERROR", "object": status});
                    let _ = pieces.send(Ok(format!("{expired}\n").into())).await;
                    return;
                }
                for (version, change) in new {
                    from = version;
                    if pieces.send(Ok(format!("{change}\n").into())).await.is_err() {
                        return;
                    }
                }
                if changed.changed().await.is_err() {
                    return;
                }
            }
        });
        Body::new(WrittenBody(body)).into_response()
    }

    fn node_answer(&self, node: &str) -> Response {
        let mut state = self.state.lock();
        let Some(answers) = state.nodes.get_mut(node) else {
            return not_found(node);
        };
        let (status, answer) = if answers.len() > 1 {
            answers.remove(0)
        } else {
            answers[0].clone()
        };
        let status = StatusCode::from_u16(status).unwrap_or_default();
        match answer {
            Value::String(text) => (status, text).into_response(),
            answer => (status, axum::Json(answer)).into_response(),
        }
    }

    async fn log(&self, name: &str, query: &HashMap<String, String>) -> Response {
        let is_stuck = {
            let state = self.state.lock();
            let Some(pod) = state.pods.get(name) else {
                return not_found(name);
            };
            let node = pod["spec"]["nodeName"].as_str().unwrap_or_default();
            state.stuck_nodes.contains(node)
        };
        if is_stuck {
            return std::future::pending().await;
        }
        let wants_earlier = query.contains_key("previous");
        let (runs, runs_now) = {
            let state = self.state.lock();
            let runs = state.runs.get(name).map_or(&[][..], Vec::as_slice);
            (runs.len(), runs.last().is_some_and(|run| !run.has_ended))
        };
        // A container that waits for its next start gives its last run for both questions.
        let back = if wants_earlier && runs_now { 2 } else { 1 };
        let Some(index) = runs.checked_sub(back) else {
            let said = format!("previous terminated container \"c\" in pod \"{name}\" not found");
            return bad_request(&said);
        };
        let since = match (query.get("sinceTime"), query.get("sinceSeconds")) {
            (Some(at), _) => DateTime::parse_from_rfc3339(at)
                .ok()
                .and_then(|at| at.timestamp_nanos_opt())
                .unwrap_or_default(),
            (None, Some(seconds)) => {
                now_nanos()
                    - seconds
                        .parse()
                        .unwrap_or(0i64)
                        .saturating_mul(1_000_000_000)
            }
            (None, None) => 0,
        };
        let follow = query.contains_key("follow");
        let (pieces, body) = mpsc::channel(1);
        tokio::spawn(
            self.clone()
                .write_log(name.to_string(), index, since, follow, pieces),
        );
        Body::new(WrittenBody(body)).into_response()
    }

    async fn write_log(
        self,
        name: String,
        index: usize,
        since: i64,
        follow: bool,
        pieces: mpsc::Sender<io::Result<Bytes>>,
    ) {
        let mut changed = self.changed.subscribe();
        let cuts = self.state.lock().cuts.len();
        let (mut next, mut long_lines) = (0, 0);
        loop {
            changed.borrow_and_update();
            let (run, cut) = {
                let state = self.state.lock();
                let runs = state.runs.get(&name);
                let run = runs.and_then(|runs| runs.get(index));
                let run = run.map(|run| FakeRun {
                    lines: run.lines.get(next..).unwrap_or_default().to_vec(),
                    rest: run.rest.clone(),
                    words: run.words.clone(),
                    ..*run
                });
                let cut = state
                    .cuts
                    .get(cuts..)
                    .and_then(|cuts| cuts.first().copied());
                (run.unwrap_or_default(), cut)
            };
            while long_lines < run.long_lines.0 {
                let nanos = run.long_lines.1 + i64::try_from(long_lines).unwrap_or_default();
                let line = format!("{} {}\n", stamp(nanos), long_line(long_lines));
                long_lines += 1;
                let bytes = line.len();
                if pieces.send(Ok(line.into())).await.is_err() {
                    return;
                }
                self.state.lock().log_bytes += bytes;
            }
            match cut {
                Some(Cut::Clean) => {
                    if let Some((nanos, rest)) = run.rest {
                        let rest = format!("{} {rest}", stamp(nanos));
                        let _ = pieces.send(Ok(rest.into())).await;
                    }
                    return;
                }
                Some(Cut::Abrupt) => {
                    let _ = pieces.send(Err(io::Error::other("cut"))).await;
                    return;
                }
                None => {}
            }
            next += run.lines.len();
            for (nanos, line) in run.lines {
                if nanos >= since {
                    let line = Bytes::from(format!("{} {line}\n", stamp(nanos)));
                    let bytes = line.len();
                    if pieces.send(Ok(line)).await.is_err() {
                        return;
                    }
                    self.state.lock().log_bytes += bytes;
                }
            }
            if run.has_ended || !follow || run.words.is_some() {
                if let Some((nanos, rest)) = run.rest {
                    let rest = format!("{} {rest}", stamp(nanos));
                    let _ = pieces.send(Ok(rest.into())).await;
                }
                if let Some(words) = run.words {
                    let _ = pieces.send(Ok(words.into())).await;
                }
                return;
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }
}

/// A line of 64 KiB, told apart by its number. It says at its start that it is an error.
pub(super) fn long_line(number: usize) -> String {
    format!(
        "E0422 10:12:33.123456 42 main.go:88] {number} {}",
        "x".repeat(64 * 1024)
    )
}

fn not_found(name: &str) -> Response {
    let status = json!({"kind": "Status", "code": 404, "message": format!("{name} not found")});
    (StatusCode::NOT_FOUND, axum::Json(status)).into_response()
}

fn bad_request(said: &str) -> Response {
    let status = json!({"kind": "Status", "code": 400, "message": said});
    (StatusCode::BAD_REQUEST, axum::Json(status)).into_response()
}

/// A log record that arrived at OneUptime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Arrived {
    pub(super) pod: String,
    pub(super) uid: String,
    pub(super) time: i64,
    pub(super) body: String,
}

/// OneUptime's ingest.
#[derive(Clone)]
pub(super) struct FakeOneUptime {
    arrived: Arc<Mutex<Vec<Arrived>>>,
    status: Arc<Mutex<u16>>,
    pub(super) base: String,
}

impl FakeOneUptime {
    pub(super) async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let mut oneuptime = Self {
            arrived: Arc::default(),
            status: Arc::new(Mutex::new(200)),
            base: String::new(),
        };
        let ingest = oneuptime.clone();
        let app = Router::new().route(
            "/otlp/v1/logs",
            post(move |body: Bytes| {
                let status = *ingest.status.lock();
                if status == 200 {
                    ingest.arrived.lock().extend(records_in(&body));
                }
                async move { StatusCode::from_u16(status).unwrap_or_default() }
            }),
        );
        oneuptime.base = format!("http://{}", serve(app).await?);
        Ok(oneuptime)
    }

    /// From now on batches are answered with this status, and taken only with a 200.
    pub(super) fn answer(&self, status: u16) {
        *self.status.lock() = status;
    }

    pub(super) fn arrived(&self) -> Vec<Arrived> {
        self.arrived.lock().clone()
    }

    /// The texts of the records from the pod `name`, by their time.
    pub(super) fn of_pod(&self, name: &str) -> Vec<String> {
        let mut of_pod = self.arrived();
        of_pod.retain(|record| record.pod == name);
        of_pod.sort_by_key(|record| record.time);
        of_pod.into_iter().map(|record| record.body).collect()
    }

    /// Waits until as many records of the pod `name` arrived, and gives them.
    pub(super) async fn expect(&self, name: &str, records: &[&str]) -> TestResult {
        let what = format!("{records:?} arrived from {name}");
        let is_there = eventually(&what, || self.of_pod(name).len() >= records.len()).await;
        assert_eq!(self.of_pod(name), records);
        is_there
    }
}

/// The records of a gzipped OTLP logs body.
fn records_in(gzipped: &[u8]) -> Vec<Arrived> {
    let mut text = String::new();
    let _ = GzDecoder::new(gzipped).read_to_string(&mut text);
    let payload: Value = serde_json::from_str(&text).unwrap_or_default();
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let mut records = Vec::new();
    for resource in list(&payload["resourceLogs"]) {
        let attribute = |key: &str| {
            list(&resource["resource"]["attributes"])
                .iter()
                .find(|attribute| attribute["key"] == key)
                .and_then(|attribute| attribute["value"]["stringValue"].as_str())
                .unwrap_or_default()
                .to_string()
        };
        for scope in list(&resource["scopeLogs"]) {
            records.extend(list(&scope["logRecords"]).iter().map(|record| {
                Arrived {
                    pod: attribute("k8s.pod.name"),
                    uid: attribute("k8s.pod.uid"),
                    time: record["timeUnixNano"]
                        .as_str()
                        .and_then(|nanos| nanos.parse().ok())
                        .unwrap_or_default(),
                    body: record["body"]["stringValue"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                }
            }));
        }
    }
    records
}

/// A log tailer at work.
pub(super) struct Tailing {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<AgentResult<()>>,
    pub(super) health: Arc<HealthState>,
}

impl Tailing {
    /// Starts a tailer that reads `cluster` and sends to `oneuptime`.
    pub(super) fn start(
        cluster: &FakeCluster,
        oneuptime: &FakeOneUptime,
        pace: Pace,
        env: &[(&str, &str)],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let otlp = OtlpExporterConfig {
            max_retries: 0,
            ..OtlpExporterConfig::new(&oneuptime.base, "k")
        };
        let mut pairs = BTreeMap::from([
            ("ONEUPTIME_URL", oneuptime.base.as_str()),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("KUBERNETES_API_URL", cluster.base.as_str()),
            ("KUBERNETES_TOKEN_PATH", "/nowhere"),
            ("BATCH_MAX_MS", "20"),
            ("LOG_RECOMBINE_FLUSH_MS", "20"),
        ]);
        pairs.extend(env.iter().copied());
        let ctx = collector_ctx(EnvSource::from_pairs(pairs), otlp)?;
        let health = ctx.health.clone();
        let (stop, stopped) = watch::channel(false);
        let tailer = K8sLogsCollector { pace };
        Ok(Self {
            stop,
            task: tokio::spawn(async move { tailer.run(ctx, stopped).await }),
            health,
        })
    }

    pub(super) async fn stop(self) -> TestResult {
        self.stop.send(true)?;
        Ok(joined(self.task).await??)
    }
}
