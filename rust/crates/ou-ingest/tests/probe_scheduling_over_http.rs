//! The probe scheduling limit over HTTP (Node's `ProbeSchedulingOverHttp.test.ts` and
//! `ProbeSchedulingReconnectOverHttp.test.ts`): the real probe ingest router on a real
//! listener, and a probe's requests on connections of their own, kept alive as a probe
//! keeps them.
//!
//! - A request for work waits in its lane for the slot an answered request gives back, and
//!   one that waits too long, or finds the queue full, is answered busy: a 429 with
//!   Retry-After to a probe that retries when busy, the endpoint's empty batch to an older
//!   one. A probe that hangs up while it waits gives its place up.
//! - While requests wait in a lane, the answer of a request it ran says
//!   `Connection: close`, at most one answer of a lane an interval, and the server closes
//!   that connection; with nothing waiting, every answer keeps it.
//! - Each is recorded as OneUptime's own metrics: `probe.scheduling.waiting`, `.slot_wait`,
//!   `.refused.count` (by `lane` and `reason`) and `.reconnect.count`.

use ou_ingest::probe_ingest::{self, ProbeIngestState, ProbeRecord, ProbeSchedulingLane};
use ou_ingest::probe_scheduling::{
    KeyedLimits, ProbeSchedulingLimiter, ProbeSchedulingReconnect, PROBE_SCHEDULING_BUSY_MESSAGE,
};
use ou_runtime::app_metrics::probe;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROBE_ID: &str = "probe-scheduling-1";
const PROBE_KEY: &str = "a-real-random-probe-key-for-scheduling";

/// A lane that runs `running` requests at once, queues `waiting`, and waits `max_wait`.
fn lane(running: usize, waiting: usize, max_wait: Duration) -> KeyedLimits {
    KeyedLimits {
        max_running: running,
        max_running_per_key: running,
        max_waiting: waiting,
        max_waiting_per_key: waiting,
        max_wait,
    }
}

fn limiter_of(every_lane: KeyedLimits) -> ProbeSchedulingLimiter {
    ProbeSchedulingLimiter::with_limits(every_lane, every_lane, every_lane, every_lane)
}

/// The probe ingest router, with `limiter` and `reconnect`, on a listener of its own.
async fn serve(
    limiter: ProbeSchedulingLimiter,
    reconnect: ProbeSchedulingReconnect,
) -> Result<(ProbeIngestState, SocketAddr), Box<dyn std::error::Error>> {
    let (state, _jobs, _buffer) = ProbeIngestState::in_memory();
    let mut state = state.with_scheduling_limiter(limiter);
    state.scheduling_reconnect = Arc::new(reconnect);
    state.register_probe(ProbeRecord {
        id: PROBE_ID.to_string(),
        key: PROBE_KEY.to_string(),
        project_id: Some("project-1".to_string()),
        name: "Scheduling".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = probe_ingest::router(state.clone());
    tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
        listener, app,
    )));
    Ok((state, address))
}

/// What a probe of either kind sends: an older one, or one that retries when busy.
fn ask(retries_when_busy: bool) -> Value {
    let mut body = json!({ "probeId": PROBE_ID, "probeKey": PROBE_KEY });
    if retries_when_busy {
        body["probeCapabilities"] = json!(["RetryWhenBusy"]);
    }
    body
}

#[derive(Debug)]
struct Answer {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Value,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn asks_to_reconnect(&self) -> bool {
        self.header("connection")
            .is_some_and(|value| value.eq_ignore_ascii_case("close"))
    }
}

/// A probe's kept-alive connection, read and written by hand so the test sees what goes
/// on it.
struct Connection {
    stream: TcpStream,
    read: Vec<u8>,
}

impl Connection {
    async fn open(address: SocketAddr) -> std::io::Result<Self> {
        Ok(Self {
            stream: TcpStream::connect(address).await?,
            read: Vec::new(),
        })
    }

    async fn send(&mut self, path: &str, body: &Value) -> std::io::Result<()> {
        let body = body.to_string();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: oneuptime.test\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        self.stream.write_all(request.as_bytes()).await
    }

    async fn answer(&mut self) -> Result<Answer, Box<dyn std::error::Error>> {
        let head_end = loop {
            if let Some(at) = self.read.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            self.fill().await?;
        };
        let head = String::from_utf8_lossy(&self.read[..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or("no status line")?;
        let headers: BTreeMap<String, String> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
            .collect();
        let length: usize = headers
            .get("content-length")
            .and_then(|length| length.parse().ok())
            .ok_or("no content-length")?;
        while self.read.len() < head_end + 4 + length {
            self.fill().await?;
        }
        let body: Vec<u8> = self.read.drain(..head_end + 4 + length).collect();
        let body = serde_json::from_slice(&body[head_end + 4..])?;
        Ok(Answer {
            status,
            headers,
            body,
        })
    }

    async fn post(
        &mut self,
        path: &str,
        body: &Value,
    ) -> Result<Answer, Box<dyn std::error::Error>> {
        self.send(path, body).await?;
        self.answer().await
    }

    async fn fill(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let mut chunk = [0u8; 4096];
        let read = tokio::time::timeout(Duration::from_secs(15), self.stream.read(&mut chunk))
            .await
            .map_err(|_| "no answer within 15 s")??;
        if read == 0 {
            return Err("the server closed the connection".into());
        }
        self.read.extend_from_slice(&chunk[..read]);
        Ok(())
    }

    /// Whether the server has closed this connection (its next read ends).
    async fn closed_by_the_server(&mut self) -> bool {
        let mut chunk = [0u8; 64];
        matches!(
            tokio::time::timeout(Duration::from_secs(5), self.stream.read(&mut chunk)).await,
            Ok(Ok(0) | Err(_))
        )
    }
}

/// Polls `done` every few milliseconds, failing after ten seconds instead of hanging.
async fn wait_until(done: impl Fn() -> bool) -> Result<(), &'static str> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() > deadline {
            return Err("timed out");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

fn refused(lane: &str, reason: &str) -> f64 {
    probe::SCHEDULING_REFUSED_COUNT.sum_of(&[("lane", lane), ("reason", reason)])
}

fn waiting_in(lane: &str) -> f64 {
    probe::SCHEDULING_WAITING
        .read_now()
        .into_iter()
        .find(|(_, attributes)| attributes == &vec![("lane".to_string(), lane.to_string())])
        .map_or(-1.0, |(value, _)| value)
}

#[tokio::test]
async fn a_request_for_work_waits_for_the_slot_an_answered_one_gives_back() -> TestResult {
    let (state, address) = serve(
        limiter_of(lane(1, 10, Duration::from_secs(10))),
        ProbeSchedulingReconnect::default(),
    )
    .await?;
    let limiter = Arc::clone(&state.scheduling_limiter);
    let lane = [("lane", "monitor-list")];
    let waits_before = probe::SCHEDULING_SLOT_WAIT.count_of(&lane);
    let waited_before = probe::SCHEDULING_SLOT_WAIT.sum_of(&lane);

    // A request of the lane is running.
    let running = limiter
        .try_acquire(ProbeSchedulingLane::MonitorList)
        .ok_or("the lane's slot")?;
    let mut probe_connection = Connection::open(address).await?;
    probe_connection.send("/monitor/list", &ask(true)).await?;
    wait_until(|| limiter.waiting_count(ProbeSchedulingLane::MonitorList) == 1).await?;
    // It waits, read as the lane's queue depth; the other lanes have room.
    assert_eq!(waiting_in("monitor-list"), 1.0);
    assert_eq!(waiting_in("work"), 0.0);
    let mut other_lane = Connection::open(address).await?;
    let work = other_lane.post("/probe/host/work", &ask(true)).await?;
    assert_eq!(
        (work.status, work.body),
        (200, json!({ "collections": [], "tests": [] }))
    );

    tokio::time::sleep(Duration::from_millis(150)).await;
    drop(running);
    let answer = probe_connection.answer().await?;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.body,
        json!({ "data": [], "count": 0, "skip": 0, "limit": 10 })
    );
    // Nothing waits behind it: the probe keeps its connection.
    assert!(!answer.asks_to_reconnect(), "{answer:?}");
    let again = probe_connection.post("/monitor/list", &ask(true)).await?;
    assert_eq!(again.status, 200);

    // How long each waited for its slot: the one that waited, and the one that did not.
    assert_eq!(
        probe::SCHEDULING_SLOT_WAIT.count_of(&lane) - waits_before,
        2
    );
    assert!(probe::SCHEDULING_SLOT_WAIT.sum_of(&lane) - waited_before >= 150.0);
    assert_eq!(limiter.waiting_count(ProbeSchedulingLane::MonitorList), 0);
    assert_eq!(waiting_in("monitor-list"), 0.0);
    Ok(())
}

#[tokio::test]
async fn a_request_that_waits_too_long_or_finds_the_queue_full_is_answered_busy() -> TestResult {
    let (state, address) = serve(
        limiter_of(lane(1, 1, Duration::from_millis(400))),
        ProbeSchedulingReconnect::default(),
    )
    .await?;
    let limiter = Arc::clone(&state.scheduling_limiter);
    let (too_long, queue_full) = (
        refused("monitor-list", "waited-too-long"),
        refused("monitor-list", "queue-full"),
    );
    let running = limiter
        .try_acquire(ProbeSchedulingLane::MonitorList)
        .ok_or("the lane's slot")?;

    // One waits, in the one place of the queue.
    let mut retrying = Connection::open(address).await?;
    retrying.send("/monitor/list", &ask(true)).await?;
    wait_until(|| limiter.waiting_count(ProbeSchedulingLane::MonitorList) == 1).await?;

    // The queue is full: an older probe is answered the empty batch at once.
    let asked_at = Instant::now();
    let mut older = Connection::open(address).await?;
    let busy = older.post("/monitor/list", &ask(false)).await?;
    assert!(asked_at.elapsed() < Duration::from_millis(400));
    assert_eq!(busy.status, 200);
    assert_eq!(
        busy.body,
        json!({ "data": [], "count": 0, "skip": 0, "limit": 10 })
    );
    assert!(!busy.asks_to_reconnect());

    // The one that waited past the limit: a 429 it reads as "ask again later".
    let waited = retrying.answer().await?;
    assert_eq!(waited.status, 429);
    assert_eq!(waited.header("retry-after"), Some("10"));
    assert_eq!(
        waited.body,
        json!({ "message": PROBE_SCHEDULING_BUSY_MESSAGE })
    );
    assert!(
        !waited.asks_to_reconnect(),
        "a refused request is not asked"
    );

    assert_eq!(refused("monitor-list", "queue-full") - queue_full, 1.0);
    assert_eq!(refused("monitor-list", "waited-too-long") - too_long, 1.0);
    assert_eq!(limiter.waiting_count(ProbeSchedulingLane::MonitorList), 0);
    drop(running);
    Ok(())
}

#[tokio::test]
async fn a_probe_that_hangs_up_while_it_waits_gives_its_place_up() -> TestResult {
    let (state, address) = serve(
        limiter_of(lane(1, 10, Duration::from_secs(30))),
        ProbeSchedulingReconnect::default(),
    )
    .await?;
    let limiter = Arc::clone(&state.scheduling_limiter);
    let running = limiter
        .try_acquire(ProbeSchedulingLane::Work)
        .ok_or("the lane's slot")?;
    let mut gone = Connection::open(address).await?;
    gone.send("/probe/host/work", &ask(true)).await?;
    wait_until(|| limiter.waiting_count(ProbeSchedulingLane::Work) == 1).await?;
    drop(gone);
    // Its place goes long before its wait would have run out.
    wait_until(|| limiter.waiting_count(ProbeSchedulingLane::Work) == 0).await?;

    let mut next = Connection::open(address).await?;
    next.send("/probe/host/work", &ask(true)).await?;
    wait_until(|| limiter.waiting_count(ProbeSchedulingLane::Work) == 1).await?;
    drop(running);
    assert_eq!(next.answer().await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn network_devices_wait_in_a_lane_of_their_own() -> TestResult {
    let (state, address) = serve(
        limiter_of(lane(1, 0, Duration::from_secs(5))),
        ProbeSchedulingReconnect::default(),
    )
    .await?;
    let limiter = Arc::clone(&state.scheduling_limiter);
    let refused_before = refused("network-devices", "queue-full");
    let mut probe_connection = Connection::open(address).await?;

    // The work lane is full: network devices are still handed out.
    let work = limiter
        .try_acquire(ProbeSchedulingLane::Work)
        .ok_or("the work lane's slot")?;
    let answer = probe_connection
        .post("/probe/network-device/list", &ask(false))
        .await?;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body["devices"], json!([]));
    assert_eq!(refused("network-devices", "queue-full"), refused_before);
    drop(work);

    // Their own lane full, they are answered busy, and counted in it.
    let devices = limiter
        .try_acquire(ProbeSchedulingLane::NetworkDevices)
        .ok_or("the network device lane's slot")?;
    let busy = probe_connection
        .post("/probe/network-device/list", &ask(false))
        .await?;
    assert_eq!((busy.status, busy.body), (200, json!({ "devices": [] })));
    assert_eq!(
        refused("network-devices", "queue-full") - refused_before,
        1.0
    );
    drop(devices);
    Ok(())
}

#[tokio::test]
async fn with_nothing_waiting_every_answer_keeps_the_connection() -> TestResult {
    let (_state, address) = serve(
        limiter_of(lane(1, 10, Duration::from_secs(5))),
        ProbeSchedulingReconnect::new(Duration::ZERO),
    )
    .await?;
    let asked_before = probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]);
    let mut probe_connection = Connection::open(address).await?;
    for _ in 0..3 {
        let answer = probe_connection.post("/monitor/list", &ask(true)).await?;
        assert_eq!(answer.status, 200);
        assert!(!answer.asks_to_reconnect(), "{answer:?}");
    }
    assert_eq!(
        probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]),
        asked_before
    );
    Ok(())
}

/// Fills `lane`'s one slot, queues a request of it on each of `connections`, then lets
/// them run one after the other, and hands back each answer, in the order they ran.
async fn run_behind_a_full_lane(
    state: &ProbeIngestState,
    address: SocketAddr,
    lane: ProbeSchedulingLane,
    path: &str,
    connections: usize,
) -> Result<Vec<(Connection, Answer)>, Box<dyn std::error::Error>> {
    let limiter = Arc::clone(&state.scheduling_limiter);
    let held = limiter.try_acquire(lane).ok_or("the lane's slot")?;
    let mut queued = Vec::new();
    for at in 0..connections {
        let mut connection = Connection::open(address).await?;
        connection.send(path, &ask(true)).await?;
        wait_until(|| limiter.waiting_count(lane) == at + 1).await?;
        queued.push(connection);
    }
    drop(held);
    let mut answered = Vec::new();
    for mut connection in queued {
        let answer = connection.answer().await?;
        answered.push((connection, answer));
    }
    Ok(answered)
}

#[tokio::test]
async fn while_a_request_waits_the_answer_of_the_one_running_asks_its_connection_to_reconnect(
) -> TestResult {
    let (state, address) = serve(
        limiter_of(lane(1, 10, Duration::from_secs(10))),
        ProbeSchedulingReconnect::new(Duration::ZERO),
    )
    .await?;
    let asked_before = probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]);
    let mut answered = run_behind_a_full_lane(
        &state,
        address,
        ProbeSchedulingLane::MonitorList,
        "/monitor/list",
        2,
    )
    .await?
    .into_iter();
    let (mut first, first_answer) = answered.next().ok_or("a first answer")?;
    let (mut second, second_answer) = answered.next().ok_or("a second answer")?;

    // The first ran while the second waited: its answer moves its connection, which the
    // server closes, so the probe's next request opens a new one.
    assert_eq!(first_answer.status, 200);
    assert!(first_answer.asks_to_reconnect(), "{first_answer:?}");
    assert!(first.closed_by_the_server().await);
    // Nothing waited behind the second: it keeps its connection.
    assert_eq!(second_answer.status, 200);
    assert!(!second_answer.asks_to_reconnect(), "{second_answer:?}");
    assert_eq!(second.post("/monitor/list", &ask(true)).await?.status, 200);

    assert_eq!(
        probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]) - asked_before,
        1.0
    );
    Ok(())
}

#[tokio::test]
async fn a_backed_up_lane_asks_one_answer_an_interval_to_reconnect_never_every_answer() -> TestResult
{
    let (state, address) = serve(
        limiter_of(lane(1, 10, Duration::from_secs(10))),
        ProbeSchedulingReconnect::new(Duration::from_secs(60)),
    )
    .await?;
    let asked_before = probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]);
    let answered = run_behind_a_full_lane(
        &state,
        address,
        ProbeSchedulingLane::MonitorList,
        "/monitor/list",
        4,
    )
    .await?;
    let asked: Vec<bool> = answered
        .iter()
        .map(|(_, answer)| answer.asks_to_reconnect())
        .collect();
    // Three answers went while others waited; only the first of the interval asked.
    assert_eq!(asked, [true, false, false, false]);
    assert_eq!(
        probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]) - asked_before,
        1.0
    );
    Ok(())
}

#[tokio::test]
async fn the_test_monitor_lane_asks_and_is_counted_on_its_own() -> TestResult {
    let (state, address) = serve(
        limiter_of(lane(1, 10, Duration::from_secs(10))),
        ProbeSchedulingReconnect::new(Duration::ZERO),
    )
    .await?;
    let (tests_before, monitors_before) = (
        probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-tests")]),
        probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]),
    );
    let answered = run_behind_a_full_lane(
        &state,
        address,
        ProbeSchedulingLane::MonitorTest,
        "/monitor-test/list",
        2,
    )
    .await?;
    assert_eq!(
        answered
            .iter()
            .map(|(_, answer)| (answer.status, answer.asks_to_reconnect()))
            .collect::<Vec<_>>(),
        [(200, true), (200, false)]
    );
    assert_eq!(
        probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-tests")]) - tests_before,
        1.0
    );
    assert_eq!(
        probe::SCHEDULING_RECONNECT_COUNT.sum_of(&[("lane", "monitor-list")]),
        monitors_before
    );
    Ok(())
}
