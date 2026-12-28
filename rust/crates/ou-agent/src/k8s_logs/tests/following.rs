//! What the log tailer reads of a cluster, and what of it arrives at OneUptime.

use super::super::Pace;
use super::fakes::{
    a_while, eventually, long_line, now_nanos, quick, Cut, FakeCluster, FakeOneUptime, Tailing,
};
use super::TestResult;
use crate::test_support::LogCapture;
use serde_json::json;
use std::time::Duration;

const SECOND: i64 = 1_000_000_000;

async fn started() -> Result<(FakeCluster, FakeOneUptime), Box<dyn std::error::Error>> {
    Ok((FakeCluster::start().await?, FakeOneUptime::start().await?))
}

/// The questions for the log of the pod `name`.
fn log_questions(cluster: &FakeCluster, name: &str) -> Vec<String> {
    cluster.asked(&format!("/pods/{name}/log"))
}

#[tokio::test]
async fn a_node_that_does_not_answer_keeps_nobody_else_waiting() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.node_is_stuck("stuck");
    for name in ["a-stuck", "b-fine", "c-stuck"] {
        if name.ends_with("stuck") {
            cluster.put(name, |pod| pod["spec"]["nodeName"] = json!("stuck"));
        }
        cluster.run(name);
    }
    cluster.write("b-fine", "INFO one");
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    oneuptime.expect("b-fine", &["INFO one"]).await?;
    cluster.write("b-fine", "INFO two");
    oneuptime
        .expect("b-fine", &["INFO one", "INFO two"])
        .await?;
    // Both others still wait for their first answer.
    assert_eq!(log_questions(&cluster, "a-stuck").len(), 1);
    assert_eq!(log_questions(&cluster, "c-stuck").len(), 1);
    tailing.stop().await
}

#[tokio::test]
async fn the_last_lines_of_a_deleted_pod_arrive() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    cluster.write("web-1", "INFO up");
    // Records are held for lines that belong to them: only their end sends the last one.
    let env = [("LOG_RECOMBINE_FLUSH_MS", "60000")];
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &env)?;
    let health = tailing.health.clone();
    eventually("the log is followed", || {
        health.snapshot().active_streams == 1
    })
    .await?;
    cluster.delete("web-1");
    a_while().await;
    cluster.write("web-1", "ERROR going down");
    cluster.write("web-1", "    at main.rs:1");
    cluster.write_rest("web-1", "bye");
    cluster.crash_untold("web-1");
    let all = ["INFO up", "ERROR going down\n    at main.rs:1", "bye"];
    oneuptime.expect("web-1", &all).await?;
    eventually("no log is followed", || {
        health.snapshot().active_streams == 0
    })
    .await?;
    assert_eq!(log_questions(&cluster, "web-1").len(), 1);
    tailing.stop().await
}

#[tokio::test]
async fn a_container_that_runs_for_a_moment_is_read_once() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    eventually("the pods are watched", || {
        !cluster.asked("watch=1").is_empty()
    })
    .await?;
    cluster.run("job-1");
    cluster.write("job-1", "INFO done");
    cluster.write_rest("job-1", "bye");
    cluster.complete("job-1");
    oneuptime.expect("job-1", &["INFO done", "bye"]).await?;
    a_while().await;
    let questions = log_questions(&cluster, "job-1").len();
    // News of the pod, but none of its container.
    cluster.put("job-1", |pod| pod["metadata"]["labels"] = json!({"a": "b"}));
    a_while().await;
    oneuptime.expect("job-1", &["INFO done", "bye"]).await?;
    assert_eq!(log_questions(&cluster, "job-1").len(), questions);
    tailing.stop().await
}

#[tokio::test]
async fn each_line_arrives_once_over_cuts_and_rotations() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    let mut written = Vec::new();
    for round in 0..12 {
        for line in 0..3 {
            // Two lines of one moment: only their number tells what was read.
            let now = now_nanos();
            for half in ["a", "b"] {
                let text = format!("INFO {round}.{line} {half}");
                cluster.write_at("web-1", now, &text);
                written.push(text);
            }
        }
        match round % 4 {
            0 => cluster.cut_logs(Cut::Clean),
            1 => cluster.cut_logs(Cut::Abrupt),
            2 => {
                let all = written.len();
                eventually("all lines arrived", || oneuptime.arrived().len() >= all).await?;
                cluster.rotate("web-1");
                cluster.cut_logs(Cut::Clean);
            }
            _ => a_while().await,
        }
    }
    eventually("all lines arrived", || {
        oneuptime.arrived().len() >= written.len()
    })
    .await?;
    a_while().await;
    let mut arrived = oneuptime.of_pod("web-1");
    arrived.sort();
    written.sort();
    assert_eq!(arrived, written);
    tailing.stop().await
}

#[tokio::test]
async fn a_line_cut_in_the_middle_arrives_whole_and_once() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    let health = tailing.health.clone();
    eventually("the log is followed", || {
        health.snapshot().active_streams == 1
    })
    .await?;
    cluster.write_rest("web-1", "INFO half a l");
    cluster.cut_logs(Cut::Clean);
    a_while().await;
    cluster.write("web-1", "INFO half a line");
    oneuptime.expect("web-1", &["INFO half a line"]).await?;
    tailing.stop().await
}

#[tokio::test]
async fn a_crash_is_read_to_its_end_before_the_next_run() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    cluster.write("web-1", "FATAL panic: out of memory");
    cluster.write("web-1", "    at main.rs:42");
    cluster.crash("web-1");
    let crash = "FATAL panic: out of memory\n    at main.rs:42";
    oneuptime.expect("web-1", &[crash]).await?;
    a_while().await;
    let questions = log_questions(&cluster, "web-1").len();
    a_while().await;
    // The crashed run was read; until the next one starts there is nothing to ask for.
    assert_eq!(log_questions(&cluster, "web-1").len(), questions);
    cluster.run("web-1");
    cluster.write("web-1", "INFO up again");
    oneuptime.expect("web-1", &[crash, "INFO up again"]).await?;
    tailing.stop().await
}

/// A container crashes and starts again while the Kubernetes API is away.
#[tokio::test]
async fn a_crash_that_nobody_could_read_is_read_later() -> TestResult {
    // Whether the container had written anything before, and whether the API knows of the new
    // run as soon as it is back.
    for (wrote_before, is_told) in [(true, true), (true, false), (false, true), (false, false)] {
        let (cluster, oneuptime) = started().await?;
        cluster.run("web-1");
        let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
        let health = tailing.health.clone();
        eventually("the log is followed", || {
            health.snapshot().active_streams == 1
        })
        .await?;
        let mut expected = Vec::new();
        if wrote_before {
            cluster.write("web-1", "INFO up");
            expected.push("INFO up");
            oneuptime.expect("web-1", &expected).await?;
        }
        cluster.be_away(true);
        cluster.write("web-1", "FATAL lost the lease");
        cluster.crash_untold("web-1");
        cluster.run_untold("web-1");
        cluster.write("web-1", "INFO up again");
        if is_told {
            cluster.tell("web-1");
        }
        a_while().await;
        cluster.be_away(false);
        expected.extend(["FATAL lost the lease", "INFO up again"]);
        oneuptime.expect("web-1", &expected).await?;
        cluster.tell("web-1");
        cluster.write("web-1", "INFO working");
        expected.push("INFO working");
        oneuptime.expect("web-1", &expected).await?;
        a_while().await;
        oneuptime.expect("web-1", &expected).await?;
        tailing.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_start_reads_no_run_that_ended_long_before_it() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    let now = now_nanos();
    // Restarted weeks ago, and running since.
    let weeks_ago = now - 21 * 86_400 * SECOND;
    cluster.run_untold("old");
    cluster.write_at("old", weeks_ago, "FATAL weeks ago");
    cluster.crash_at("old", weeks_ago);
    cluster.run("old");
    cluster.write_at("old", now - 3_600 * SECOND, "INFO an hour ago");
    cluster.write("old", "INFO now");
    // Ended weeks ago.
    cluster.run("job");
    cluster.write_at("job", weeks_ago, "INFO done");
    cluster.complete("job");
    cluster.edit_untold("job", |pod| {
        pod["status"]["containerStatuses"][0]["state"]["terminated"]["finishedAt"] =
            json!("2020-01-01T00:00:00Z");
    });
    // Restarted right before the tailer starts.
    cluster.run_untold("fresh");
    cluster.write_at("fresh", now - 60 * SECOND, "INFO a minute ago");
    cluster.write_at("fresh", now - 3 * SECOND, "FATAL just now");
    cluster.crash_at("fresh", now - 3 * SECOND);
    cluster.run("fresh");
    cluster.write("fresh", "INFO up again");
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    oneuptime.expect("old", &["INFO now"]).await?;
    let fresh = ["FATAL just now", "INFO up again"];
    oneuptime.expect("fresh", &fresh).await?;
    a_while().await;
    oneuptime.expect("old", &["INFO now"]).await?;
    oneuptime.expect("fresh", &fresh).await?;
    let asked_for_old = log_questions(&cluster, "old");
    assert!(
        !asked_for_old.iter().any(|uri| uri.contains("previous")),
        "{asked_for_old:?}"
    );
    assert!(
        asked_for_old[0].contains("sinceSeconds=1"),
        "{asked_for_old:?}"
    );
    assert_eq!(log_questions(&cluster, "job"), Vec::<String>::new());
    tailing.stop().await
}

#[tokio::test]
async fn a_log_larger_than_the_tailers_memory_is_read_piece_by_piece() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    // The run that crashed right before the start wrote a gigabyte.
    let now = now_nanos();
    cluster.run_untold("web-1");
    cluster.write_long_lines("web-1", 16 * 1024, now - SECOND);
    cluster.crash_at("web-1", now);
    cluster.run("web-1");
    oneuptime.answer(503);
    let pace = Pace {
        stop_within: Duration::from_millis(100),
        ..quick()
    };
    let tailing = Tailing::start(&cluster, &oneuptime, pace, &[])?;
    eventually("the log is read", || cluster.log_bytes() > 8 << 20).await?;
    // Nothing is taken off the tailer, so it reads no further.
    let mut read = 0;
    while cluster.log_bytes() > read {
        read = cluster.log_bytes();
        a_while().await;
    }
    assert!(read < 256 << 20, "{read} bytes were read");
    assert!(oneuptime.arrived().is_empty());
    tailing.stop().await
}

#[tokio::test]
async fn nothing_is_lost_while_oneuptime_is_away() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    for name in ["big", "small", "short"] {
        cluster.run(name);
    }
    oneuptime.answer(503);
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    let health = tailing.health.clone();
    eventually("the logs are followed", || {
        health.snapshot().active_streams == 3
    })
    .await?;
    // More than the tailer holds at a time.
    let long_lines = 12 * 16;
    let now = now_nanos();
    for number in 0..long_lines {
        let at = now + i64::try_from(number)?;
        cluster.write_at("big", at, &long_line(number));
    }
    cluster.write("small", "INFO one");
    cluster.write("short", "INFO short");
    cluster.crash_untold("short");
    a_while().await;
    cluster.delete("short");
    cluster.write("small", "INFO two");
    a_while().await;
    assert!(oneuptime.arrived().is_empty());
    oneuptime.answer(200);
    oneuptime.expect("small", &["INFO one", "INFO two"]).await?;
    oneuptime.expect("short", &["INFO short"]).await?;
    eventually("the big log arrived", || {
        oneuptime.of_pod("big").len() >= long_lines
    })
    .await?;
    let all: Vec<String> = (0..long_lines).map(long_line).collect();
    assert!(oneuptime.of_pod("big") == all, "the big log is not whole");
    tailing.stop().await
}

#[tokio::test]
async fn the_pods_are_listed_once_and_then_watched() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    for name in ["p-0", "p-1", "p-2", "p-3", "p-4"] {
        cluster.run(name);
    }
    let pace = Pace {
        last_lines_within: Duration::from_millis(200),
        ..quick()
    };
    let tailing = Tailing::start(&cluster, &oneuptime, pace, &[])?;
    let health = tailing.health.clone();
    eventually("all are followed", || health.snapshot().active_streams == 5).await?;
    cluster.run("p-5");
    cluster.write("p-5", "INFO new");
    oneuptime.expect("p-5", &["INFO new"]).await?;
    // Two pods a page.
    let lists = || cluster.asked("/api/v1/pods?limit=").len();
    assert_eq!(lists(), 3);
    // The watch expires, and with it the news that a pod is gone: a new list tells.
    cluster.delete_untold("p-0");
    cluster.expire_watches();
    eventually("the pods are listed anew", || lists() == 6).await?;
    eventually("the lost pod is given up", || {
        health.snapshot().active_streams == 5
    })
    .await?;
    cluster.run("p-6");
    eventually("the new one is followed", || {
        health.snapshot().active_streams == 6
    })
    .await?;
    assert_eq!(lists(), 6);
    tailing.stop().await
}

#[tokio::test]
async fn a_log_that_stays_quiet_is_opened_anew() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    cluster.write("web-1", "INFO one");
    let pace = Pace {
        quiet_for: Duration::from_millis(100),
        ..quick()
    };
    let tailing = Tailing::start(&cluster, &oneuptime, pace, &[])?;
    let opened = || log_questions(&cluster, "web-1").len();
    eventually("its log is opened anew", || opened() > 3).await?;
    cluster.write("web-1", "INFO two");
    oneuptime.expect("web-1", &["INFO one", "INFO two"]).await?;
    tailing.stop().await
}

#[tokio::test]
async fn what_is_held_is_sent_at_a_stop() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    cluster.write("web-1", "ERROR last");
    cluster.write("web-1", "    at main.rs:1");
    let env = [
        ("LOG_RECOMBINE_FLUSH_MS", "60000"),
        ("BATCH_MAX_MS", "60000"),
    ];
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &env)?;
    eventually("the log is read", || cluster.log_bytes() > 80).await?;
    a_while().await;
    assert!(oneuptime.arrived().is_empty());
    tailing.stop().await?;
    assert_eq!(oneuptime.of_pod("web-1"), ["ERROR last\n    at main.rs:1"]);
    Ok(())
}

#[tokio::test]
async fn a_record_waits_for_its_next_lines_but_not_for_ever() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    cluster.write("web-1", "ERROR boom");
    let env = [("LOG_RECOMBINE_FLUSH_MS", "3000")];
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &env)?;
    eventually("the log is read", || cluster.log_bytes() > 0).await?;
    a_while().await;
    cluster.write("web-1", "    at main.rs:1");
    let record = "ERROR boom\n    at main.rs:1";
    oneuptime.expect("web-1", &[record]).await?;
    tailing.stop().await
}

#[tokio::test]
async fn what_a_node_says_in_place_of_a_log_is_no_line_of_it() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("cleaned-up");
    cluster.write("cleaned-up", "INFO done");
    cluster.node_says(
        "cleaned-up",
        Some("unable to retrieve container logs for containerd://cleaned-up-0"),
    );
    cluster.complete("cleaned-up");
    cluster.run("crowded");
    cluster.node_says(
        "crowded",
        Some("failed to create fsnotify watcher: too many open files"),
    );
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    oneuptime.expect("cleaned-up", &["INFO done"]).await?;
    a_while().await;
    let questions = log_questions(&cluster, "cleaned-up").len();
    let of_crowded = log_questions(&cluster, "crowded").len();
    a_while().await;
    // The node keeps nothing more of the one that ended; the other is tried again.
    assert_eq!(log_questions(&cluster, "cleaned-up").len(), questions);
    assert!(log_questions(&cluster, "crowded").len() > of_crowded);
    cluster.node_says("crowded", None);
    cluster.write("crowded", "INFO working");
    oneuptime.expect("crowded", &["INFO working"]).await?;
    oneuptime.expect("cleaned-up", &["INFO done"]).await?;
    tailing.stop().await
}

#[tokio::test]
async fn a_new_pod_of_the_same_name_is_another_pod() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("db-0");
    cluster.write("db-0", "INFO old");
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    oneuptime.expect("db-0", &["INFO old"]).await?;
    // A StatefulSet has replaced its pod, and the watch has not told yet.
    cluster.forget_runs("db-0");
    cluster.run_untold("db-0");
    cluster.write("db-0", "INFO new");
    cluster.edit_untold("db-0", |pod| pod["metadata"]["uid"] = json!("uid-new"));
    cluster.cut_logs(Cut::Clean);
    a_while().await;
    oneuptime.expect("db-0", &["INFO old"]).await?;
    cluster.tell("db-0");
    oneuptime.expect("db-0", &["INFO old", "INFO new"]).await?;
    let uids: Vec<String> = oneuptime
        .arrived()
        .into_iter()
        .map(|record| record.uid)
        .collect();
    assert_eq!(uids, ["uid-db-0", "uid-new"]);
    tailing.stop().await
}

#[tokio::test]
async fn a_pod_can_opt_out_and_in_again() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    let now = now_nanos();
    cluster.run("web-1");
    cluster.write_at("web-1", now - 6 * SECOND, "INFO before");
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &[])?;
    let health = tailing.health.clone();
    oneuptime.expect("web-1", &["INFO before"]).await?;
    let opt_out = |value: Option<&str>| {
        cluster.put("web-1", |pod| {
            pod["metadata"]["annotations"] = json!({"oneuptime.com/pod-logs": value});
        });
    };
    opt_out(Some("false"));
    eventually("the log is left alone", || {
        health.snapshot().active_streams == 0
    })
    .await?;
    cluster.write_at("web-1", now - 3 * SECOND, "INFO meanwhile");
    a_while().await;
    opt_out(None);
    cluster.write("web-1", "INFO after");
    oneuptime
        .expect("web-1", &["INFO before", "INFO after"])
        .await?;
    a_while().await;
    oneuptime
        .expect("web-1", &["INFO before", "INFO after"])
        .await?;
    tailing.stop().await
}

#[tokio::test]
async fn two_tailers_share_the_pods_and_each_line_arrives_once() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    let names: Vec<String> = (0..12).map(|number| format!("web-{number}")).collect();
    for name in &names {
        cluster.run(name);
        cluster.write_at(name, now_nanos() - 30 * SECOND, "INFO one");
    }
    let tailer = |index: &str, since: &str| {
        let env = [
            ("SHARD_INDEX", index),
            ("SHARD_COUNT", "2"),
            ("SINCE_SECONDS_ON_START", since),
        ];
        Tailing::start(&cluster, &oneuptime, quick(), &env)
    };
    let (first, second) = (tailer("0", "60")?, tailer("1", "60")?);
    for name in &names {
        oneuptime.expect(name, &["INFO one"]).await?;
    }

    // Nobody reads for one that is away, and it goes on with its own pods when it is back.
    second.stop().await?;
    for name in &names {
        cluster.write(name, "INFO two");
    }
    let has_two = |name: &&String| oneuptime.of_pod(name).len() == 2;
    let share = 5;
    eventually("the first tailer reads on", || {
        names.iter().filter(has_two).count() == share
    })
    .await?;
    a_while().await;
    assert_eq!(names.iter().filter(has_two).count(), share);
    let second = tailer("1", "10")?;
    for name in &names {
        oneuptime.expect(name, &["INFO one", "INFO two"]).await?;
    }
    a_while().await;
    assert_eq!(oneuptime.arrived().len(), 2 * names.len());
    first.stop().await?;
    second.stop().await
}

/// The chart's test `pod-log-namespaces_test.yaml` says what it makes of each of these rules.
#[tokio::test]
async fn the_rules_of_the_chart_say_whose_lines_arrive() -> TestResult {
    let pods = [("dns", "kube-system"), ("web", "app")];
    for (rules, include, exclude, arrive) in [
        ("the default ones", "", "kube-system", &["web"][..]),
        ("none", "", "", &["dns", "web"][..]),
        (
            "one that includes kube-system",
            "kube-system",
            "",
            &["dns"][..],
        ),
    ] {
        let (cluster, oneuptime) = started().await?;
        for (name, namespace) in pods {
            cluster.put(name, |pod| pod["metadata"]["namespace"] = json!(namespace));
            cluster.run(name);
            cluster.write(name, "INFO up");
        }
        let env = [
            ("NAMESPACE_INCLUDE", include),
            ("NAMESPACE_EXCLUDE", exclude),
        ];
        let tailing = Tailing::start(&cluster, &oneuptime, quick(), &env)?;
        for name in arrive {
            oneuptime.expect(name, &["INFO up"]).await?;
        }
        a_while().await;
        for (name, _) in pods {
            let is_read = !log_questions(&cluster, name).is_empty();
            assert_eq!(is_read, arrive.contains(&name), "{rules}: {name}");
        }
        tailing.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn lines_below_min_severity_are_read_but_never_sent() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    for line in ["INFO fine", "DEBUG chatter", "ERROR boom", "just a word"] {
        cluster.write("web-1", line);
    }
    let env = [("MIN_SEVERITY", "ERROR")];
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &env)?;
    // Only a severity that a line says is held against it.
    let kept = ["ERROR boom", "just a word"];
    oneuptime.expect("web-1", &kept).await?;
    cluster.cut_logs(Cut::Clean);
    a_while().await;
    oneuptime.expect("web-1", &kept).await?;
    tailing.stop().await
}

#[tokio::test]
async fn pods_wait_until_the_os_of_their_node_is_known() -> TestResult {
    let logs = LogCapture::start()?;
    let (cluster, oneuptime) = started().await?;
    let node = |os: &str| json!({"metadata": {"labels": {"kubernetes.io/os": os}}});
    let on_nodes = [
        ("a", "flaky", vec![(500, json!({})), (200, node("Linux"))]),
        ("b", "flaky", Vec::new()),
        ("c", "garbage", vec![(200, json!("not json"))]),
        ("d", "bare", vec![(200, json!({"metadata": {}}))]),
        ("e", "windows", vec![(200, node("windows"))]),
        ("f", "", Vec::new()),
    ];
    for (name, on, answers) in on_nodes {
        if !answers.is_empty() {
            cluster.node(on, answers);
        }
        cluster.put(name, |pod| pod["spec"]["nodeName"] = json!(on));
        cluster.run(name);
        cluster.write(name, "INFO up");
    }
    let env = [("NODE_OS_INCLUDE", "linux")];
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &env)?;
    let health = tailing.health.clone();
    // Nothing is lost by the wait.
    oneuptime.expect("a", &["INFO up"]).await?;
    oneuptime.expect("b", &["INFO up"]).await?;
    eventually("the unreadable node is asked again", || {
        cluster.asked("/nodes/garbage").len() > 2
    })
    .await?;
    assert_eq!(health.snapshot().active_streams, 2);
    // One question for all pods of a node, and none once it was answered.
    assert_eq!(cluster.asked("/nodes/flaky").len(), 2);
    assert_eq!(cluster.asked("/nodes/bare").len(), 1);
    assert_eq!(cluster.asked("/nodes/windows").len(), 1);
    let text = logs.text()?;
    assert!(
        text.contains("failed to read node OS; will retry node=\"flaky\"")
            && text.contains("500 Internal Server Error"),
        "{text}"
    );
    // Nobody asks for a node once no pod waits for it.
    cluster.delete("c");
    a_while().await;
    let questions = cluster.asked("/nodes/garbage").len();
    a_while().await;
    assert_eq!(cluster.asked("/nodes/garbage").len(), questions);
    tailing.stop().await
}

#[tokio::test]
async fn a_node_whose_os_is_not_known_is_asked_again_only_after_a_while() -> TestResult {
    assert_eq!(Pace::default().node_os_retry, Duration::from_secs(30));
    let (cluster, oneuptime) = started().await?;
    cluster.node("locked", vec![(403, json!({}))]);
    for name in ["a", "b", "c"] {
        cluster.put(name, |pod| pod["spec"]["nodeName"] = json!("locked"));
        cluster.run(name);
    }
    let pace = Pace {
        node_os_retry: Duration::from_secs(600),
        ..quick()
    };
    let env = [("NODE_OS_INCLUDE", "windows")];
    let tailing = Tailing::start(&cluster, &oneuptime, pace, &env)?;
    eventually("the node is asked", || !cluster.asked("/nodes/").is_empty()).await?;
    cluster.put("a", |pod| pod["metadata"]["labels"] = json!({"a": "b"}));
    a_while().await;
    assert_eq!(cluster.asked("/nodes/").len(), 1);
    tailing.stop().await
}

#[tokio::test]
async fn healthz_says_what_has_been_failing_for_long() -> TestResult {
    let (cluster, oneuptime) = started().await?;
    cluster.run("web-1");
    let env = [("HEALTH_EXPORT_FAIL_SECONDS", "1")];
    let tailing = Tailing::start(&cluster, &oneuptime, quick(), &env)?;
    let health = tailing.health.clone();
    eventually("the log is followed", || {
        health.snapshot().active_streams == 1
    })
    .await?;
    let reasons = || health.snapshot().reasons.join(" ");
    // A refused key: OneUptime takes nothing, and will not take it later either.
    oneuptime.answer(401);
    let refused = "log export has been failing for 1s: OTLP export rejected";
    eventually("the refused logs are told", || {
        cluster.write("web-1", "INFO one");
        reasons().starts_with(refused)
    })
    .await?;
    oneuptime.answer(200);
    eventually("the exports work again", || {
        cluster.write("web-1", "INFO two");
        health.snapshot().healthy
    })
    .await?;
    assert_eq!(health.snapshot().last_export_error, None);
    cluster.be_away(true);
    let away = "reading the cluster's pods has been failing for 1s: k8s watch pods failed";
    eventually("the failing watch is told", || reasons().starts_with(away)).await?;
    assert_eq!(health.snapshot().active_streams, 0);
    cluster.be_away(false);
    eventually("all works again", || {
        health.snapshot().healthy && health.snapshot().active_streams == 1
    })
    .await?;
    tailing.stop().await
}
