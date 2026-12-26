//! Which node a call goes to, and what becomes of the task of a change (Node's
//! `ProxmoxExecutor.test.ts`: "a write's task" and "every node").

use super::*;
use crate::proxmox_ai::tests::{
    answer, assert_no_secret, data, page, redirect, refusal, settings, silence, went_well,
    FakeCluster, Reply, TestResult, ENCODED_UPID, START, UPID,
};
use crate::test_support::LogCapture;
use ou_config::EnvSource;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

// ---- The task of a change ----------------------------------------------------------------------

/// A node that takes a change as `UPID`, then answers each question about the task with the next
/// of `statuses` (the last one again and again), and one for its log with `log`.
fn task_of(statuses: Vec<Reply>, log: Reply) -> FakeCluster {
    let asked = AtomicUsize::new(0);
    FakeCluster::new(move |request| {
        if request.method == Method::POST {
            return data(&json!(UPID));
        }
        if request.path.contains("/log") {
            return log.clone();
        }
        let nth = asked.fetch_add(1, Ordering::Relaxed);
        let last = statuses.last().cloned();
        let running = || data(&json!({ "status": "running" }));
        statuses.get(nth).cloned().or(last).unwrap_or_else(running)
    })
}

fn stopped(exit_status: &str) -> Reply {
    data(&json!({ "status": "stopped", "exitstatus": exit_status, "upid": UPID }))
}

/// `summary` below the task's id, as a change prints them.
fn below_the_task(summary: &str) -> String {
    format!("\"{UPID}\"\n\n{summary}")
}

fn status_path() -> String {
    format!("GET 192.168.1.10 /api2/json/nodes/pve1/tasks/{ENCODED_UPID}/status")
}

#[tokio::test(start_paused = true)]
async fn a_change_is_done_when_its_task_is() -> TestResult {
    let running = data(&json!({ "status": "running", "upid": UPID }));
    let api = task_of(
        vec![running.clone(), running, stopped("OK")],
        data(&json!([])),
    );
    let started = Instant::now();
    let done = api.run(&settings(&[]), START).await?;
    let summary = format!("Task {UPID} finished: OK");
    assert_eq!(done, went_well(&below_the_task(&summary)));
    let change = "POST 192.168.1.10 /api2/json/nodes/pve1/qemu/101/status/start".to_string();
    assert_eq!(
        api.sent(),
        [change, status_path(), status_path(), status_path()]
    );
    // Asked at once, then once a second.
    assert_eq!(started.elapsed(), Duration::from_secs(2));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_change_whose_task_failed_has_failed_with_the_start_of_its_log() -> TestResult {
    let failed = "command 'qm start 101' failed: exit code 1";
    let log = json!([
        { "n": 1, "t": "kvm: -drive file=/dev/pve/vm-101-disk-0: Could not open" },
        { "n": 2, "t": "TASK ERROR: start failed" },
    ]);
    let api = task_of(vec![stopped(failed)], data(&log));
    let outcome = api.run(&settings(&[]), START).await?;
    let summary = format!("Task {UPID} failed: {failed}\nTask log (first 50 lines):\nkvm: -drive file=/dev/pve/vm-101-disk-0: Could not open\nTASK ERROR: start failed");
    assert_eq!(
        outcome,
        ResourceCommandExecutionResult {
            success: false,
            exit_code: 1,
            error: Some(format!(
                "Exit code 1: Proxmox VE task {UPID} failed: {failed}"
            )),
            ..went_well(&below_the_task(&summary))
        }
    );
    let log_read = format!(
        "GET 192.168.1.10 /api2/json/nodes/pve1/tasks/{ENCODED_UPID}/log?limit={MAX_TASK_LOG_LINES}"
    );
    assert_eq!(api.sent().last(), Some(&log_read));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_failed_task_says_how_to_read_a_log_the_agent_could_not_read() -> TestResult {
    let api = task_of(vec![stopped("")], refusal(403, "Permission check failed"));
    let outcome = api.run(&settings(&[]), START).await?;
    assert!(!outcome.success);
    let summary = format!("Task {UPID} failed: (no exit status)\nRead its log with: pvesh get /nodes/pve1/tasks/{UPID}/log");
    assert_eq!(outcome.stdout, below_the_task(&summary));
    // A task that logged nothing has nothing to read.
    let api = task_of(vec![stopped("interrupted")], data(&json!([])));
    let outcome = api.run(&settings(&[]), START).await?;
    let summary = format!("Task {UPID} failed: interrupted");
    assert_eq!(outcome.stdout, below_the_task(&summary));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_task_that_ended_with_warnings_went_well_and_says_where_they_are() -> TestResult {
    let api = task_of(vec![stopped("WARNINGS: 2")], data(&json!([])));
    let done = api.run(&settings(&[]), START).await?;
    let summary = format!("Task {UPID} finished with WARNINGS: 2. Read its log with: pvesh get /nodes/pve1/tasks/{UPID}/log");
    assert_eq!(done, went_well(&below_the_task(&summary)));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_task_still_running_when_the_time_is_over_says_how_to_follow_it() -> TestResult {
    let api = task_of(Vec::new(), data(&json!([])));
    let started = Instant::now();
    let taken = api.run_within(&settings(&[]), START, 10_000).await?;
    let summary = format!("Task {UPID} was still running when the agent stopped waiting (8.5 s after the call). Follow it with: pvesh get /nodes/pve1/tasks/{UPID}/status");
    assert_eq!(taken, went_well(&below_the_task(&summary)));
    let waited = Duration::from_secs(10) - TASK_WAIT_HEADROOM;
    assert_eq!(started.elapsed(), waited);
    // Each question may take what is left of that time, and no more.
    let limits: Vec<Duration> = api
        .requests()
        .iter()
        .skip(1)
        .map(|sent| sent.timeout)
        .collect();
    assert_eq!(limits.len(), 9);
    for (second, limit) in (0u32..).zip(limits) {
        assert_eq!(limit, waited - TASK_POLL_INTERVAL * second);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_task_that_cannot_be_read_leaves_the_change_taken() -> TestResult {
    let closed = silence(FailureKind::Reset, Some("ECONNRESET"), "socket hang up");
    for (reply, why) in [
        (
            refusal(403, "Permission check failed"),
            "HTTP 403 Permission check failed",
        ),
        (closed, "socket hang up"),
        (answer(200, "OK", "<html></html>"), "HTTP 200 OK"),
    ] {
        let api = task_of(vec![reply], data(&json!([])));
        let taken = api.run(&settings(&[]), START).await?;
        let summary = format!("The agent could not follow task {UPID} ({why}). Check it with: pvesh get /nodes/pve1/tasks/{UPID}/status");
        assert_eq!(taken, went_well(&below_the_task(&summary)));
        assert_eq!(api.sent().len(), 2, "it was asked again after {why}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn only_the_task_of_a_change_is_followed() -> TestResult {
    let env = settings(&[]);
    let api = FakeCluster::new(|_| data(&json!("not-a-upid")));
    let done = api.run(&env, START).await?;
    assert_eq!(done, went_well("\"not-a-upid\""));
    assert_eq!(api.sent().len(), 1);
    let api = FakeCluster::new(|_| data(&json!(UPID)));
    api.run(&env, "pvesh get /nodes/pve1/tasks").await?;
    assert_eq!(api.sent().len(), 1);
    // One whose id the agent has no command for is said to be unknown, and never to be done.
    let api = FakeCluster::new(|_| data(&json!("UPID:")));
    let taken = api.run(&env, START).await?;
    assert_eq!(taken, went_well("\"UPID:\"\n\nThe agent could not follow task UPID:. Look at it in the task list of its node."));
    assert_eq!(api.sent().len(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_secret_in_a_tasks_end_is_not_told() -> TestResult {
    let api = task_of(
        vec![stopped("mount failed (password=Sup3rS3cret!)")],
        data(&json!([{ "n": 1, "t": "mount -o password=Sup3rS3cret!" }])),
    );
    let outcome = api.run(&settings(&[]), START).await?;
    assert_eq!(outcome.exit_code, 1);
    let said = format!("{outcome:?}");
    assert!(!said.contains("Sup3rS3cret"), "{said}");
    Ok(())
}

// ---- Several nodes -----------------------------------------------------------------------------

const NODES: &str = "[192.168.1.10,192.168.1.11,192.168.1.12]";
const NODE_1: &str = "https://192.168.1.10:8006";
const NODE_2: &str = "https://192.168.1.11:8006";
const NODE_3: &str = "https://192.168.1.12:8006";
const CHECK: &str = "Check PVE_HOST and PVE_NODES (every node's own address) and PVE_PORT (8006 by default), and that the agent's network reaches them.";
const VERSION: &str = "pvesh get /version";

fn three_nodes() -> EnvSource {
    settings(&[("PVE_NODES", NODES)])
}

fn no_connection() -> Reply {
    let words = "connect ECONNREFUSED 192.168.1.10:8006";
    silence(FailureKind::Connect, Some("ECONNREFUSED"), words)
}

fn version() -> Reply {
    data(&json!({ "version": "8.2.4" }))
}

/// Three nodes of which `PVE_HOST`'s answers with `first` and each other one with `others`.
fn first_node(first: Reply, others: Reply) -> FakeCluster {
    FakeCluster::new(move |request| {
        if request.host == "192.168.1.10" {
            first.clone()
        } else {
            others.clone()
        }
    })
}

/// The hosts that were asked, by the last number of their address.
fn hosts(api: &FakeCluster) -> Vec<String> {
    let number = |request: &DirectRequest| {
        let (_, number) = request.host.rsplit_once('.').unwrap_or_default();
        number.to_string()
    };
    api.requests().iter().map(number).collect()
}

/// The time each request had, and how much of it for its connection, in seconds.
fn limits(api: &FakeCluster) -> Vec<(u64, Option<u64>)> {
    let limits = |request: &DirectRequest| {
        let connecting = request.connect_timeout.map(|limit| limit.as_secs());
        (request.timeout.as_secs(), connecting)
    };
    api.requests().iter().map(limits).collect()
}

#[tokio::test(start_paused = true)]
async fn a_single_node_has_all_the_time_for_its_connection() -> TestResult {
    for nodes in ["", "[192.168.1.10]", "[not a node, http://x]"] {
        let api = FakeCluster::new(|_| version());
        let env = settings(&[("PVE_NODES", nodes)]);
        let read = api.run(&env, VERSION).await?;
        assert!(read.success, "{nodes}: {read:?}");
        assert_eq!(hosts(&api), ["10"], "{nodes}");
        assert_eq!(limits(&api), [(30, None)], "{nodes}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_read_the_first_node_cannot_be_reached_for_is_asked_of_the_next() -> TestResult {
    let logged = LogCapture::start()?;
    let api = first_node(no_connection(), data(&json!([])));
    let read = api.run(&three_nodes(), "pvesh get /cluster/status").await?;
    assert_eq!(read, went_well("[]"));
    assert_eq!(hosts(&api), ["10", "11"]);
    // The same request, each with a limit of its own for the connection.
    assert_eq!(limits(&api), [(30, Some(5)), (30, Some(5))]);
    let requests = api.requests();
    assert!(requests
        .windows(2)
        .all(|pair| pair[0].path == pair[1].path && pair[0].headers == pair[1].headers));
    let logged = logged.text()?;
    assert!(logged.contains("could not be reached"), "{logged}");
    assert!(logged.contains("another node of PVE_NODES"), "{logged}");
    assert_no_secret(&logged);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_node_that_answered_is_asked_first_from_then_on() -> TestResult {
    let is_second_down = Arc::new(AtomicBool::new(false));
    let down = Arc::clone(&is_second_down);
    let api = FakeCluster::new(move |request| match request.host.as_str() {
        "192.168.1.10" => no_connection(),
        "192.168.1.11" if down.load(Ordering::Relaxed) => {
            silence(FailureKind::Connect, Some("EHOSTUNREACH"), "connect")
        }
        _ => version(),
    });
    let env = three_nodes();
    api.run(&env, VERSION).await?;
    api.run(&env, VERSION).await?;
    is_second_down.store(true, Ordering::Relaxed);
    assert!(api.run(&env, VERSION).await?.success);
    // The first is down, the second answers. Then the second at once. Then that one is down
    // too: PVE_HOST's again, and the third.
    assert_eq!(hosts(&api), ["10", "11", "11", "11", "10", "12"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_node_that_does_not_answer_costs_a_command_five_seconds_once() -> TestResult {
    let api = FakeCluster::new(|request| {
        if request.host == "192.168.1.10" {
            let limit = request.connect_timeout.unwrap_or(request.timeout);
            let words = format!("no connection within {}ms", limit.as_millis());
            (limit, silence(FailureKind::ConnectTimeout, None, &words).1)
        } else {
            version()
        }
    });
    let env = three_nodes();
    let started = Instant::now();
    assert!(api.run_within(&env, VERSION, 12_000).await?.success);
    assert_eq!(started.elapsed(), CONNECT_ATTEMPT_LIMIT);
    // The next node had what was left of the command's time.
    assert_eq!(limits(&api), [(12, Some(5)), (7, Some(5))]);
    // The next command does not wait for the one that is down.
    assert!(api.run_within(&env, VERSION, 12_000).await?.success);
    assert_eq!(started.elapsed(), CONNECT_ATTEMPT_LIMIT);
    assert_eq!(hosts(&api), ["10", "11", "11"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn when_the_time_is_over_each_node_that_was_tried_is_named() -> TestResult {
    let api = FakeCluster::new(|request| {
        let limit = request.connect_timeout.unwrap_or(request.timeout);
        let words = format!("no connection within {}ms", limit.as_millis());
        (limit, silence(FailureKind::ConnectTimeout, None, &words).1)
    });
    let unreached = api.run_within(&three_nodes(), VERSION, 6_000).await?;
    assert_eq!(limits(&api), [(6, Some(5)), (1, Some(1))]);
    assert_eq!(hosts(&api), ["10", "11"]);
    assert_eq!(unreached, never_ran(format!("Could not connect to the Proxmox VE API of any node. {NODE_1}: no connection within 5000ms; {NODE_2}: no connection within 1000ms. {CHECK}")));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn when_no_node_can_be_reached_each_is_named_with_why() -> TestResult {
    let api = FakeCluster::new(|request| match request.host.as_str() {
        "192.168.1.10" => no_connection(),
        "192.168.1.11" => silence(FailureKind::Connect, Some("ENOTFOUND"), "getaddrinfo"),
        _ => silence(FailureKind::Connect, Some("EHOSTUNREACH"), "connect"),
    });
    let unreached = api.run(&three_nodes(), VERSION).await?;
    assert_eq!(hosts(&api), ["10", "11", "12"]);
    // Nothing is left to try after the last one.
    assert_eq!(limits(&api).last(), Some(&(30, None)));
    assert_eq!(unreached, never_ran(format!("Could not connect to the Proxmox VE API of any node. {NODE_1}: nothing is listening there (connection refused); {NODE_2}: the name \"192.168.1.11\" does not resolve (ENOTFOUND); {NODE_3}: there is no route to it (EHOSTUNREACH). {CHECK}")));
    Ok(())
}

/// What a node may have been sent, or may not be asked for, whatever others there are.
fn ends_the_call() -> [Reply; 3] {
    [
        silence(FailureKind::Timeout, None, "no answer within 30000ms"),
        silence(FailureKind::Reset, Some("ECONNRESET"), "socket hang up"),
        silence(FailureKind::Tls, Some("CERT_HAS_EXPIRED"), "expired"),
    ]
}

#[tokio::test(start_paused = true)]
async fn a_change_that_may_have_reached_a_node_is_never_sent_to_another() -> TestResult {
    for reply in ends_the_call() {
        let may_be_done = matches!(&reply.1, Err(error) if error.may_have_been_sent());
        for command in [VERSION, START] {
            let api = first_node(reply.clone(), version());
            let outcome = api.run(&three_nodes(), command).await?;
            assert!(!outcome.success, "{outcome:?}");
            assert_eq!(hosts(&api), ["10"], "{outcome:?}");
            let error = outcome.error.clone().unwrap_or_default();
            assert!(error.contains(NODE_1) && !error.contains(NODE_2), "{error}");
            // What may have been carried out has output, so that it does not read as if it
            // had never run.
            assert_eq!(outcome.exit_code, -1);
            let said = if may_be_done { error.as_str() } else { "" };
            assert_eq!(outcome.stderr, said);
            assert_eq!(
                error.contains("may still have been carried out"),
                may_be_done && command == START,
                "{error}"
            );
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_change_no_node_got_goes_to_the_next_and_its_task_is_followed_there() -> TestResult {
    let asked = AtomicUsize::new(0);
    let api = FakeCluster::new(move |request| {
        if request.host == "192.168.1.10" {
            return no_connection();
        }
        if request.method == Method::POST {
            return data(&json!(UPID));
        }
        if asked.fetch_add(1, Ordering::Relaxed) == 0 {
            return data(&json!({ "status": "running" }));
        }
        stopped("OK")
    });
    let done = api.run(&three_nodes(), START).await?;
    assert!(done.success, "{done:?}");
    assert_eq!(hosts(&api), ["10", "11", "11", "11"]);
    let methods: Vec<Method> = api.requests().into_iter().map(|sent| sent.method).collect();
    assert_eq!(
        methods,
        [Method::POST, Method::POST, Method::GET, Method::GET]
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn what_an_answer_says_names_the_node_it_came_from() -> TestResult {
    for (reply, said) in [
        (
            refusal(596, "Broken pipe"),
            "The node the agent talks to (192.168.1.11) could not reach the node this call is for",
        ),
        (
            redirect("https://login.example.com/"),
            "The server at https://192.168.1.11:8006 answered GET /version with a redirect",
        ),
        (
            page("<html>login</html>"),
            "Exit code 1: the server at https://192.168.1.11:8006 answered, but not as the Proxmox VE API does",
        ),
    ] {
        let api = first_node(no_connection(), reply);
        let outcome = api.run(&three_nodes(), VERSION).await?;
        let error = outcome.error.unwrap_or_default();
        assert!(error.contains(said), "{error}");
        // An answer is an answer: the third node is not asked.
        assert_eq!(hosts(&api), ["10", "11"]);
    }
    Ok(())
}
