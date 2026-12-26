//! What is read of the guests' task log and what OneUptime is sent of it, against a cluster of
//! the test's own (Node's `ProxmoxGuestTasks.test.ts` and `ProxmoxGuestPowerTask.test.ts`).

use super::*;
use crate::direct_http::{DirectFuture, DirectRequest, FailureKind};
use crate::otlp::OtlpExporterConfig;
use crate::proxmox_ai::tests::{
    assert_no_secret, data, page, refusal, settings, silence, FakeCluster, Reply, TestResult,
    OWN_TOKEN, TOKEN_ID, TOKEN_SECRET,
};
use crate::test_support::{scripted_otlp, LogCapture};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// When the logs of these tests are read, in Unix seconds.
const NOW: u64 = 1_760_000_000;

fn minutes_ago(minutes: u64) -> u64 {
    NOW - minutes * 60
}

/// A guest as `/cluster/resources?type=vm` lists it.
fn guest(kind: &str, vmid: u64, node: &str, status: &str) -> Value {
    json!({
        "id": format!("{kind}/{vmid}"),
        "type": kind,
        "vmid": vmid,
        "node": node,
        "status": status,
        "name": format!("guest-{vmid}"),
        "template": 0,
        "maxcpu": 2,
        "uptime": 0,
    })
}

/// A finished task as `/nodes/{node}/tasks` lists it.
fn task(node: &str, kind: &str, user: &str, began: u64, ended: u64, status: &str) -> Value {
    json!({
        "upid": format!("UPID:{node}:0001A2B3:0C4D5E6F:{began:X}:{kind}:101:{user}:"),
        "node": node,
        "type": kind,
        "id": "101",
        "user": user,
        "starttime": began,
        "endtime": ended,
        "status": status,
    })
}

/// web-1 (101) was stopped by alice. db-1 (102) was stopped through HA by bob, whose request
/// the HA manager carried out as root@pam. api-1 (103) failed to start. cache-1 (104) started
/// and then went down without a task. The container 200 has consoles and backups in its log
/// only. 900 is a template, and 105 runs.
fn guests() -> Value {
    let mut template = guest("qemu", 900, "pve1", "stopped");
    template["template"] = json!(1);
    json!([
        guest("qemu", 101, "pve1", "stopped"),
        guest("qemu", 102, "pve2", "stopped"),
        guest("qemu", 103, "pve1", "stopped"),
        guest("qemu", 104, "pve2", "stopped"),
        guest("lxc", 200, "pve1", "stopped"),
        template,
        guest("qemu", 105, "pve1", "running"),
    ])
}

fn log_of(vmid: &str) -> Value {
    let failed = "start failed: QEMU exited with code 1";
    let at = minutes_ago;
    match vmid {
        "101" => json!([
            task("pve1", "vncproxy", "alice@pve", at(5), at(4), "OK"),
            task("pve1", "qmstop", "alice@pve", at(120), at(120) + 2, "OK"),
            task("pve1", "qmstart", "root@pam", at(3000), at(3000) + 3, "OK"),
        ]),
        "102" => json!([
            task("pve2", "qmshutdown", "root@pam", at(30), at(29), "OK"),
            task("pve2", "hastop", "bob@pve", at(30) - 6, at(30) - 5, "OK"),
        ]),
        "103" => json!([
            task("pve1", "qmstart", "root@pam", at(10), at(10) + 1, failed),
            task("pve1", "qmstart", "root@pam", at(12), at(12) + 1, failed),
        ]),
        "104" => json!([task(
            "pve2",
            "qmstart",
            "root@pam",
            at(4000),
            at(4000) + 2,
            "OK"
        )]),
        "200" => json!([
            task("pve1", "vncshell", "root@pam", at(5), at(4), "OK"),
            task("pve1", "vzdump", "root@pam", at(600), at(590), "OK"),
        ]),
        _ => json!([]),
    }
}

/// The node and the guest whose log a request asks for; `None` for the list of the guests.
fn asked_for(request: &DirectRequest) -> Option<(String, String)> {
    let (node, query) = request
        .path
        .strip_prefix("/api2/json/nodes/")?
        .split_once("/tasks?vmid=")?;
    let vmid = query.strip_suffix("&limit=25")?;
    Some((node.to_string(), vmid.to_string()))
}

/// What a cluster that is well answers.
fn well(request: &DirectRequest) -> Reply {
    asked_for(request).map_or_else(|| data(&guests()), |(_, vmid)| data(&log_of(&vmid)))
}

/// What a node says of a request it cannot pass on to the node it is for.
fn not_passed_on() -> Reply {
    refusal(595, "Connection refused")
}

/// A reporter for `cluster`, whose OneUptime answers with `answers` and then takes everything.
/// It says what it was sent in the second place.
async fn reporter(
    cluster: &FakeCluster,
    env: EnvSource,
    answers: &[u16],
) -> Result<(GuestTaskReporter, Arc<Mutex<Vec<Value>>>), Box<dyn std::error::Error>> {
    let (base, sent) = scripted_otlp(answers).await?;
    let mut settings = OtlpExporterConfig::new(base, "ingestion-key-1");
    settings.max_retries = 0;
    let runtime = PveRuntime {
        transport: Arc::clone(&cluster.runtime.transport),
        user_agent: cluster.runtime.user_agent.clone(),
        answered_last: Arc::default(),
    };
    let reporter = GuestTaskReporter {
        runtime,
        env: Arc::new(env),
        exporter: Arc::new(OtlpExporter::new(settings)?),
        cluster: "pve-prod".to_string(),
        agent_version: "18.8.0".to_string(),
        next_guest: 0,
        said: None,
    };
    Ok((reporter, sent))
}

/// The settings of the collector and a second node.
fn two_nodes() -> EnvSource {
    settings(&[("PVE_NODES", "[192.168.1.10,192.168.1.11]")])
}

/// The data points of a request, by guest: the value and the attributes.
fn points_of(request: &Value) -> BTreeMap<String, (f64, BTreeMap<String, String>)> {
    let metric = &request["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0];
    let points = metric["gauge"]["dataPoints"].as_array().cloned();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    points
        .unwrap_or_default()
        .iter()
        .map(|point| {
            let attributes = point["attributes"].as_array().cloned().unwrap_or_default();
            let attributes: BTreeMap<String, String> = attributes
                .iter()
                .map(|one| (text(&one["key"]), text(&one["value"]["stringValue"])))
                .collect();
            let value = point["asDouble"].as_f64().unwrap_or(f64::NAN);
            (
                attributes.get("id").cloned().unwrap_or_default(),
                (value, attributes),
            )
        })
        .collect()
}

fn guests_of(request: &Value) -> Vec<String> {
    points_of(request).into_keys().collect()
}

/// How often the log says `what` as a warning.
fn warned(logs: &LogCapture, what: &str) -> std::io::Result<usize> {
    let text = logs.text()?;
    let is_warning = |line: &&str| line.contains(" WARN ") && line.contains(what);
    Ok(text.lines().filter(is_warning).count())
}

// ---- What is read ------------------------------------------------------------------------------

#[tokio::test]
async fn a_round_reads_the_guests_and_then_the_log_of_each_stopped_one_on_its_node() -> TestResult {
    let cluster = FakeCluster::new(well);
    let (mut reporter, _) = reporter(&cluster, two_nodes(), &[]).await?;
    reporter.tick().await;
    let mut sent = cluster.sent();
    let first = "GET 192.168.1.10 /api2/json/cluster/resources?type=vm";
    assert_eq!(sent.remove(0), first);
    sent.sort();
    // A template and a guest that runs are not asked about.
    let logs = [
        ("pve1", 101),
        ("pve1", 103),
        ("pve1", 200),
        ("pve2", 102),
        ("pve2", 104),
    ];
    let logs = logs.map(|(node, vmid)| {
        format!("GET 192.168.1.10 /api2/json/nodes/{node}/tasks?vmid={vmid}&limit=25")
    });
    assert_eq!(sent, logs);
    assert!(cluster.requests().iter().all(|read| read.body.is_none()));
    Ok(())
}

/// A token that may only start and stop guests is shown its own user's tasks alone: web-1,
/// which alice stopped, would have none.
#[tokio::test]
async fn the_collectors_token_sees_who_stopped_a_guest_where_the_agents_own_does_not() -> TestResult
{
    let collectors = format!("PVEAPIToken={TOKEN_ID}={TOKEN_SECRET}");
    let cluster = FakeCluster::new(move |request| {
        let is_collectors = request
            .headers
            .iter()
            .any(|(_, value)| *value == collectors);
        match asked_for(request) {
            Some(_) if !is_collectors => data(&json!([])),
            _ => well(request),
        }
    });
    let (mut reporter, sent) = reporter(&cluster, settings(&OWN_TOKEN), &[]).await?;
    reporter.tick().await;
    let points = points_of(&sent.lock()[0]);
    assert_eq!(points["qemu/101"].1["pve.task.user"], "alice@pve");
    assert_eq!(points["qemu/102"].1["pve.task.user"], "bob@pve");
    Ok(())
}

#[tokio::test]
async fn with_the_agents_own_token_alone_it_reads_with_that_one() -> TestResult {
    let cluster = FakeCluster::new(well);
    let [own_id, own_secret] = OWN_TOKEN;
    let no_collectors = [("PVE_API_TOKEN_ID", ""), ("PVE_API_TOKEN_SECRET", "")];
    let env = settings(&[own_id, own_secret, no_collectors[0], no_collectors[1]]);
    let (mut reporter, sent) = reporter(&cluster, env, &[]).await?;
    reporter.tick().await;
    let own = format!("PVEAPIToken={}={}", own_id.1, own_secret.1);
    for read in cluster.requests() {
        assert_eq!(read.headers[0], ("Authorization".to_string(), own.clone()));
    }
    assert_eq!(sent.lock().len(), 1);
    Ok(())
}

/// A read changes nothing: whatever became of it at one node, the next one is asked.
#[tokio::test]
async fn while_a_node_gives_no_answer_the_next_is_read_and_kept_to() -> TestResult {
    for (kind, code) in [
        (FailureKind::Connect, Some("ECONNREFUSED")),
        (FailureKind::ConnectTimeout, None),
        (FailureKind::Timeout, None),
    ] {
        let cluster = FakeCluster::new(move |request| match request.host.as_str() {
            "192.168.1.10" => silence(kind, code, "no answer"),
            _ => well(request),
        });
        let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
        reporter.tick().await;
        reporter.tick().await;
        assert_eq!(sent.lock().len(), 2, "{kind:?}");
        let asked: Vec<String> = cluster.requests().into_iter().map(|r| r.host).collect();
        let first = asked.iter().filter(|host| *host == "192.168.1.10");
        // Once, and never again after the other one answered.
        assert_eq!(first.count(), 1, "{kind:?}: {asked:?}");
        assert_eq!(asked.len(), 13, "{kind:?}: {asked:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_round_reads_a_hundred_guests_four_at_a_time_and_the_next_goes_on_after_them(
) -> TestResult {
    let many: Vec<Value> = (1000..1120)
        .map(|vmid| guest("qemu", vmid, "pve1", "stopped"))
        .collect();
    let (at_once, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let mut cluster = FakeCluster::new(|_| data(&json!([])));
    let busiest = Arc::clone(&most);
    cluster.runtime.transport = Arc::new(move |request: DirectRequest| -> DirectFuture {
        let (_, reply) = match asked_for(&request) {
            Some(_) => data(&json!([])),
            None => data(&json!(many)),
        };
        let (at_once, busiest) = (Arc::clone(&at_once), Arc::clone(&busiest));
        Box::pin(async move {
            let now = at_once.fetch_add(1, Ordering::SeqCst) + 1;
            busiest.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(1)).await;
            at_once.fetch_sub(1, Ordering::SeqCst);
            reply
        })
    });
    let (mut reporter, sent) = reporter(&cluster, settings(&[]), &[]).await?;
    reporter.tick().await;
    reporter.tick().await;
    assert_eq!(most.load(Ordering::SeqCst), 4);
    let sent = sent.lock();
    let named = |from: u64, to: u64| -> Vec<String> {
        (from..to).map(|vmid| format!("qemu/{vmid}")).collect()
    };
    assert_eq!(guests_of(&sent[0]), named(1000, 1100));
    // The twenty that were left, and then from the first on again.
    let mut second = named(1000, 1080);
    second.extend(named(1100, 1120));
    assert_eq!(guests_of(&sent[1]), second);
    Ok(())
}

// ---- What is sent ------------------------------------------------------------------------------

#[tokio::test]
async fn each_guests_last_power_task_reaches_oneuptime_on_the_collectors_cluster() -> TestResult {
    let cluster = FakeCluster::new(well);
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    reporter.tick().await;
    let sent = sent.lock();
    assert_eq!(sent.len(), 1);
    let of_cluster = &sent[0]["resourceMetrics"][0];
    // The cluster, and that the task log says this, not the collector.
    assert_eq!(
        of_cluster["resource"]["attributes"],
        json!([
            {"key": "proxmox.cluster.name", "value": {"stringValue": "pve-prod"}},
            {"key": "proxmox.report.source", "value": {"stringValue": "task-log"}},
        ])
    );
    let scope = &of_cluster["scopeMetrics"][0];
    assert_eq!(
        scope["scope"],
        json!({"name": "oneuptime-proxmox-guest-tasks", "version": "18.8.0"})
    );
    let metric = &scope["metrics"][0];
    assert_eq!(metric["name"], "pve_guest_last_power_task");
    assert_eq!(metric["unit"], "s");

    let points = points_of(&sent[0]);
    let named: Vec<&str> = points.keys().map(String::as_str).collect();
    assert_eq!(
        named,
        ["lxc/200", "qemu/101", "qemu/102", "qemu/103", "qemu/104"]
    );
    let (ended, web) = &points["qemu/101"];
    assert_eq!(*ended, (minutes_ago(120) + 2) as f64);
    let expected = [
        ("id", "qemu/101"),
        ("node", "pve1"),
        ("pve.id", "101"),
        ("pve.scope", "guest"),
        ("pve.task.node", "pve1"),
        ("pve.task.status", "OK"),
        ("pve.task.type", "qmstop"),
        ("pve.task.user", "alice@pve"),
        ("pve.type", "qemu"),
    ];
    let web: Vec<(&str, &str)> = web.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(web, expected);

    let shown = |id: &str| {
        let (ended, all) = &points[id];
        let part = |name: &str| all[name].clone();
        let (kind, user) = (part("pve.task.type"), part("pve.task.user"));
        (kind, user, part("pve.task.status"), *ended)
    };
    let is = |kind: &str, user: &str, status: &str, ended: u64| {
        let [kind, user, status] = [kind, user, status].map(str::to_string);
        (kind, user, status, ended as f64)
    };
    // The request, which names who asked, and not the stop of the HA manager's.
    let request = is("hastop", "bob@pve", "OK", minutes_ago(30) - 5);
    assert_eq!(shown("qemu/102"), request);
    // Proxmox VE's own reason for a start that failed.
    let why = "start failed: QEMU exited with code 1";
    let failed = is("qmstart", "root@pam", why, minutes_ago(10) + 1);
    assert_eq!(shown("qemu/103"), failed);
    // Nothing stopped it.
    let started = is("qmstart", "root@pam", "OK", minutes_ago(4000) + 2);
    assert_eq!(shown("qemu/104"), started);
    // None in its whole log: what OneUptime kept of it goes.
    assert_eq!(shown("lxc/200"), is("", "", "", 0));
    Ok(())
}

/// What a reading says holds from when the stopped guests were listed: OneUptime leaves out one
/// for a guest it has seen running since.
#[tokio::test]
async fn a_reading_carries_the_time_at_which_the_stopped_guests_were_listed() -> TestResult {
    let listed_at: Arc<Mutex<Option<DateTime<Utc>>>> = Arc::default();
    let clock = Arc::clone(&listed_at);
    let cluster = FakeCluster::new(move |request| {
        if asked_for(request).is_none() {
            *clock.lock() = Some(Utc::now());
        }
        let (_, reply) = well(request);
        (Duration::from_millis(20), reply)
    });
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    let began = Utc::now();
    reporter.tick().await;
    let listed_at = listed_at.lock().ok_or("the guests were not listed")?;
    let sent = sent.lock();
    let metric = &sent[0]["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0];
    let points = metric["gauge"]["dataPoints"].as_array();
    let points = points.ok_or("no data points")?;
    assert_eq!(points.len(), 5);
    for point in points {
        let time = point["timeUnixNano"].as_str().unwrap_or_default();
        let time = DateTime::from_timestamp_nanos(time.parse()?);
        assert!(began <= time && time <= listed_at, "{time} {listed_at}");
    }
    Ok(())
}

#[tokio::test]
async fn a_cluster_without_a_stopped_guest_is_read_and_nothing_is_sent() -> TestResult {
    let running = json!([guest("qemu", 105, "pve1", "running")]);
    let cluster = FakeCluster::new(move |_| data(&running));
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    reporter.tick().await;
    let listed = "GET 192.168.1.10 /api2/json/cluster/resources?type=vm";
    assert_eq!(cluster.sent(), [listed]);
    assert!(sent.lock().is_empty());
    Ok(())
}

/// Twenty-five consoles since the stop: that the log holds no stop is not what they say.
#[tokio::test]
async fn a_log_that_goes_on_behind_its_newest_tasks_says_nothing_of_the_guest() -> TestResult {
    let is_full = Arc::new(AtomicBool::new(true));
    let still_full = Arc::clone(&is_full);
    let cluster = FakeCluster::new(move |request| match asked_for(request) {
        None => data(&json!([
            guest("qemu", 101, "pve1", "stopped"),
            guest("qemu", 103, "pve1", "stopped")
        ])),
        Some((_, vmid)) if vmid == "101" => {
            let count = if still_full.load(Ordering::SeqCst) {
                25
            } else {
                24
            };
            let console = task("pve1", "vncproxy", "alice@pve", NOW - 60, NOW - 30, "OK");
            data(&json!(vec![console; count]))
        }
        Some((_, vmid)) => data(&log_of(&vmid)),
    });
    let logs = LogCapture::start()?;
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    reporter.tick().await;
    is_full.store(false, Ordering::SeqCst);
    reporter.tick().await;
    let sent = sent.lock();
    assert_eq!(guests_of(&sent[0]), ["qemu/103"]);
    let read_to_its_end = points_of(&sent[1]);
    assert_eq!(read_to_its_end["qemu/101"].0, 0.0);
    // It is no failure either.
    assert_eq!(warned(&logs, "task log")?, 0);
    Ok(())
}

// ---- What cannot be read -----------------------------------------------------------------------

#[tokio::test]
async fn a_guest_whose_log_cannot_be_read_is_left_for_the_next_round() -> TestResult {
    let is_down = Arc::new(AtomicBool::new(true));
    let still_down = Arc::clone(&is_down);
    let cluster = FakeCluster::new(move |request| match asked_for(request) {
        Some((node, _)) if node == "pve2" && still_down.load(Ordering::SeqCst) => not_passed_on(),
        _ => well(request),
    });
    let logs = LogCapture::start()?;
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    reporter.tick().await;
    reporter.tick().await;
    // Not a word of those on pve2: what OneUptime knows of them stays.
    let of_pve1 = ["lxc/200", "qemu/101", "qemu/103"];
    assert_eq!(guests_of(&sent.lock()[0]), of_pve1);
    assert_eq!(guests_of(&sent.lock()[1]), of_pve1);
    let said = "Read the task log of 3 of the 5 stopped guests; the others are read again next round. The first that failed: https://192.168.1.10:8006/api2/json/nodes/pve2/tasks?vmid=102&limit=25 answered HTTP 595 Connection refused";
    assert_eq!(warned(&logs, said)?, 1, "{}", logs.text()?);

    is_down.store(false, Ordering::SeqCst);
    reporter.tick().await;
    assert_eq!(guests_of(&sent.lock()[2]).len(), 5);
    let text = logs.text()?;
    let again = "Reading the guests' task log again.";
    assert_eq!(text.matches(again).count(), 1, "{text}");
    Ok(())
}

/// How many guests a problem meets, and which, changes from round to round in a large cluster.
#[tokio::test]
async fn the_same_problem_at_other_guests_is_not_said_again() -> TestResult {
    let many: Vec<Value> = (1000..1130)
        .map(|vmid| {
            let node = if vmid % 7 == 0 { "pve2" } else { "pve1" };
            guest("qemu", vmid, node, "stopped")
        })
        .collect();
    let cluster = FakeCluster::new(move |request| match asked_for(request) {
        None => data(&json!(many)),
        Some((node, _)) if node == "pve2" => not_passed_on(),
        Some(_) => data(&json!([])),
    });
    let logs = LogCapture::start()?;
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    for _ in 0..3 {
        reporter.tick().await;
    }
    assert_eq!(sent.lock().len(), 3);
    assert_eq!(
        warned(&logs, "of the 100 stopped guests")?,
        1,
        "{}",
        logs.text()?
    );
    Ok(())
}

#[tokio::test]
async fn a_log_the_token_may_not_read_is_said_once_however_many_rounds_it_lasts() -> TestResult {
    let is_refused = Arc::new(AtomicBool::new(true));
    let still_refused = Arc::clone(&is_refused);
    let cluster = FakeCluster::new(move |request| {
        if asked_for(request).is_some() && still_refused.load(Ordering::SeqCst) {
            return refusal(403, "Permission check failed (/nodes/pve1, Sys.Audit)");
        }
        well(request)
    });
    let logs = LogCapture::start()?;
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    reporter.tick().await;
    reporter.tick().await;
    assert!(sent.lock().is_empty());
    let said = "Could not read the guests' task log: https://192.168.1.10:8006/api2/json/nodes/pve1/tasks?vmid=101&limit=25 answered HTTP 403 Permission check failed (/nodes/pve1, Sys.Audit)";
    assert_eq!(warned(&logs, said)?, 1, "{}", logs.text()?);

    is_refused.store(false, Ordering::SeqCst);
    reporter.tick().await;
    assert_eq!(sent.lock().len(), 1);
    // A problem that comes back is said again.
    is_refused.store(true, Ordering::SeqCst);
    reporter.tick().await;
    assert_eq!(warned(&logs, said)?, 2, "{}", logs.text()?);
    assert_no_secret(&logs.text()?);
    Ok(())
}

/// None of these says that the guests have no such task, or that no guest is stopped.
#[tokio::test]
async fn an_answer_that_is_no_list_is_a_log_that_was_not_read() -> TestResult {
    let cut = || {
        let (_, reply) = data(&json!([]));
        let reply = reply.map(|mut answer| {
            answer.truncated = true;
            answer
        });
        (Duration::ZERO, reply)
    };
    type Answer = fn() -> Reply;
    let answers: [(Answer, &str); 3] = [
        (
            || page("<html>Sign in</html>"),
            "did not answer with a list",
        ),
        (|| data(&Value::Null), "did not answer with a list"),
        (cut, "answered more than the agent reads"),
    ];
    for (answer, why) in answers {
        for is_list in [true, false] {
            let cluster = FakeCluster::new(move |request| {
                if asked_for(request).is_none() == is_list {
                    answer()
                } else {
                    well(request)
                }
            });
            let logs = LogCapture::start()?;
            let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
            reporter.tick().await;
            assert!(sent.lock().is_empty(), "{why}");
            let path = if is_list {
                "/cluster/resources?type=vm"
            } else {
                "/nodes/pve1/tasks?vmid=101&limit=25"
            };
            let said = format!("Could not read the guests' task log: https://192.168.1.10:8006/api2/json{path} {why}");
            assert_eq!(warned(&logs, &said)?, 1, "{}", logs.text()?);
        }
    }
    Ok(())
}

#[tokio::test]
async fn when_no_node_answers_the_log_says_what_came_of_the_last() -> TestResult {
    let cluster = FakeCluster::new(|request| {
        let message = format!("connect ECONNREFUSED {}:8006", request.host);
        silence(FailureKind::Connect, Some("ECONNREFUSED"), &message)
    });
    let logs = LogCapture::start()?;
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[]).await?;
    reporter.tick().await;
    assert!(sent.lock().is_empty());
    let said = "Could not read the guests' task log: no node's Proxmox VE API answered: connect ECONNREFUSED 192.168.1.11:8006";
    assert_eq!(warned(&logs, said)?, 1, "{}", logs.text()?);
    Ok(())
}

#[tokio::test]
async fn readings_oneuptime_does_not_take_are_said_once() -> TestResult {
    let cluster = FakeCluster::new(well);
    let logs = LogCapture::start()?;
    let (mut reporter, sent) = reporter(&cluster, two_nodes(), &[503, 503]).await?;
    for _ in 0..3 {
        reporter.tick().await;
    }
    assert_eq!(sent.lock().len(), 1);
    let said = "Could not send the last tasks of the stopped guests to OneUptime: ";
    assert_eq!(warned(&logs, said)?, 1, "{}", logs.text()?);
    Ok(())
}

#[tokio::test]
async fn with_a_setting_that_is_wrong_nothing_is_read_and_the_log_says_what_to_set() -> TestResult {
    let no_token = [("PVE_API_TOKEN_ID", ""), ("PVE_API_TOKEN_SECRET", "")];
    let cases: [(&[(&str, &str)], &str); 4] = [
        (&no_token, "No Proxmox VE API token is set."),
        (
            &[("PVE_PORT", "eighty")],
            "PVE_PORT=\"eighty\" is not a port",
        ),
        (
            &[("PVE_CA_FILE", "/no/such.pem")],
            "Could not read PVE_CA_FILE=\"/no/such.pem\"",
        ),
        (
            &[("PVE_HOST", "http://pve1")],
            "PVE_HOST=\"http://pve1\" is a http:// address",
        ),
    ];
    for (wrong, said) in cases {
        let cluster = FakeCluster::new(well);
        let logs = LogCapture::start()?;
        let (mut reporter, sent) = reporter(&cluster, settings(wrong), &[]).await?;
        reporter.tick().await;
        reporter.tick().await;
        assert!(cluster.requests().is_empty());
        assert!(sent.lock().is_empty());
        let said = format!("Not reading the guests' task log: {said}");
        assert_eq!(warned(&logs, &said)?, 1, "{}", logs.text()?);
    }
    Ok(())
}

// ---- The last power task -----------------------------------------------------------------------

/// The last power task of a log: what it is, whose it is and when it ended.
fn last_of(log: &[Value]) -> Option<(String, String, u64)> {
    let log: Vec<JsValue> = log.iter().map(JsValue::from).collect();
    last_power_task(&log).map(|task| (task.kind, task.user, task.ended as u64))
}

#[test]
fn it_is_the_newest_that_ended_whatever_came_after_and_however_the_log_is_ordered() {
    let at = minutes_ago;
    let entry = |kind: &str, minutes: u64| {
        task(
            "pve1",
            kind,
            "alice@pve",
            at(minutes),
            at(minutes) + 3,
            "OK",
        )
    };
    let is = |kind: &str, minutes: u64| {
        Some((kind.to_string(), "alice@pve".to_string(), at(minutes) + 3))
    };
    // Consoles, backups and settings say nothing of why it is stopped.
    let others = [
        entry("vncproxy", 5),
        entry("vzdump", 60),
        entry("qmconfig", 70),
    ];
    let log = [&others[..], &[entry("qmstop", 120), entry("qmstart", 3000)]].concat();
    assert_eq!(last_of(&log), is("qmstop", 120));
    let log = [
        entry("qmstart", 3000),
        entry("qmshutdown", 30),
        entry("qmstop", 300),
    ];
    assert_eq!(last_of(&log), is("qmshutdown", 30));
    assert_eq!(last_of(&others), None);
    assert_eq!(last_of(&[]), None);
    for kind in POWER_TASKS {
        assert_eq!(last_of(&[entry(kind, 1)]), is(kind, 1), "{kind}");
    }
}

#[test]
fn a_task_that_still_runs_is_not_yet_what_it_does() {
    let at = minutes_ago;
    let mut running = task("pve1", "qmshutdown", "alice@pve", at(1), at(1), "OK");
    if let Some(running) = running.as_object_mut() {
        running.remove("endtime");
        running.remove("status");
    }
    let stop = task("pve1", "qmstop", "bob@pve", at(120), at(120) + 3, "OK");
    let last = last_of(&[running, stop]);
    assert_eq!(
        last,
        Some(("qmstop".to_string(), "bob@pve".to_string(), at(120) + 3))
    );
}

/// The HA manager stops a guest as root@pam: whose stop it is, is whoever asked right before it
/// began, however long the guest then took to go down.
#[test]
fn a_stop_of_the_ha_managers_is_the_request_it_carries_out_and_any_other_is_its_own() {
    let at = minutes_ago;
    for (what, began, ended, user, asked_from, asked_to, is_request) in [
        ("seconds later", 30, 29, "root@pam", 6, 5, true),
        ("a quarter of an hour long", 30, 14, "root@pam", 6, 5, true),
        ("nine minutes later", 30, 29, "root@pam", 540, 539, true),
        ("eleven minutes later", 30, 29, "root@pam", 660, 659, false),
        ("hours later", 30, 29, "root@pam", 9000, 8999, false),
        ("of somebody else's", 30, 29, "carol@pam", 6, 5, false),
    ] {
        let began = at(began);
        let asked = (began - asked_from, began - asked_to);
        let log = [
            task("pve2", "qmshutdown", user, began, at(ended), "OK"),
            task("pve1", "hashutdown", "bob@pve", asked.0, asked.1, "OK"),
        ];
        let expected = if is_request {
            // The request as it is: its own time, and not the stop's.
            ("hashutdown".to_string(), "bob@pve".to_string(), asked.1)
        } else {
            ("qmshutdown".to_string(), user.to_string(), at(ended))
        };
        assert_eq!(last_of(&log), Some(expected), "{what}");
    }
    // One that was asked for while the stop already ran is not what began it.
    let log = [
        task("pve1", "vzstop", "root@pam", at(30), at(28), "OK"),
        task("pve1", "hastop", "bob@pve", at(29), at(29) + 1, "OK"),
    ];
    let own = ("vzstop".to_string(), "root@pam".to_string(), at(28));
    assert_eq!(last_of(&log), Some(own));
}

#[test]
fn the_apis_entries_are_read_as_they_are_written_and_anything_else_is_left_out() {
    let read = |entry: Value| StoppedGuest::of(&JsValue::from(&entry));
    let mut as_text = guest("lxc", 300, "pve3", "stopped");
    as_text["vmid"] = json!("300");
    let is = |vmid: &str| StoppedGuest {
        kind: "lxc",
        vmid: vmid.to_string(),
        node: "pve3".to_string(),
    };
    assert_eq!(read(as_text), Some(is("300")));
    for not_one in [
        json!({"type": "storage", "node": "pve1", "storage": "local", "status": "stopped"}),
        json!({"type": "qemu", "vmid": "abc", "node": "pve1", "status": "stopped"}),
        json!({"type": "qemu", "vmid": 1.5, "node": "pve1", "status": "stopped"}),
        json!({"type": "lxc", "vmid": 300, "status": "stopped"}),
        json!({"type": "lxc", "vmid": 300, "node": " ", "status": "stopped"}),
        json!({"type": "lxc", "vmid": 300, "node": "pve1", "status": "unknown"}),
        json!({"vmid": 300, "node": "pve1", "status": "stopped"}),
        json!("not a guest"),
        Value::Null,
    ] {
        assert_eq!(read(not_one.clone()), None, "{not_one}");
    }

    let entry = json!({
        "type": "vzshutdown", "user": " automation@pve!nightly ", "status": " WARNINGS: 1",
        "starttime": "1731457185",
    });
    let expected = PowerTask {
        kind: "vzshutdown".to_string(),
        user: "automation@pve!nightly".to_string(),
        status: "WARNINGS: 1".to_string(),
        node: String::new(),
        began: 1_731_457_185.0,
        ended: 1_731_457_185.0,
    };
    assert_eq!(PowerTask::of(&JsValue::from(&entry)), Some(expected));
    for not_one in [
        json!({"id": 101}),
        json!("x"),
        Value::Null,
        json!({"type": "qmstop", "status": "OK"}),
        json!({"type": "qmstop", "status": "OK", "starttime": 0}),
    ] {
        let read = PowerTask::of(&JsValue::from(&not_one));
        assert_eq!(read, None, "{not_one}");
    }
}

/// Every five minutes when nothing is set, never more than once a minute, and not at all at 0.
#[test]
fn the_log_is_read_as_often_as_the_setting_says() {
    for (written, every) in [
        (None, Some(300)),
        (Some(""), Some(300)),
        (Some("  "), Some(300)),
        (Some("600"), Some(600)),
        (Some("5"), Some(60)),
        (Some("0"), None),
        (Some("often"), Some(300)),
        (Some("-5"), Some(300)),
    ] {
        let mut env = settings(&[("ONEUPTIME_AI_AGENT_RESOURCE_TYPE", "proxmox")]);
        if let Some(written) = written {
            env.set("ONEUPTIME_PROXMOX_GUEST_TASKS_INTERVAL_SECONDS", written);
        }
        let config = ResourceAiConfig::from_env(&env, None);
        let read = config.proxmox_guest_tasks_enabled;
        let read = read.then_some(config.proxmox_guest_tasks_interval.as_secs());
        assert_eq!(read, every, "{written:?}");
    }
}
