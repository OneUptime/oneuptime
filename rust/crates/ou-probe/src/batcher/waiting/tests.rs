//! What the checks find while OneUptime takes no results (#17769).

use super::*;
use crate::batcher::tests::{quick_config, response};
use crate::test_support::{capture_logs, probe_client, serve, wait_until, CapturedLogs};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use futures::future::join_all;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;
/// What OneUptime answers a request with the results of these steps.
type Answer = fn(&[String]) -> StatusCode;

const A_DAY: Option<Duration> = Some(Duration::from_secs(24 * 60 * 60));
const AWAY: &str = "OneUptime does not take the results of checks now";
const BACK: &str = "What this probe kept is sent now";

fn takes_all(_: &[String]) -> StatusCode {
    StatusCode::OK
}

fn is_restarting(_: &[String]) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

/// A OneUptime that answers as it is told to.
#[derive(Clone)]
struct OneUptime {
    answer: Arc<Mutex<Answer>>,
    /// The steps whose results came, request by request.
    asked: Arc<Mutex<Vec<Vec<String>>>>,
    /// The results it took.
    taken: Arc<Mutex<Vec<Value>>>,
}

impl OneUptime {
    fn that(answer: Answer) -> Self {
        Self {
            answer: Arc::new(Mutex::new(answer)),
            asked: Arc::default(),
            taken: Arc::default(),
        }
    }

    fn now(&self, answer: Answer) {
        *self.answer.lock() = answer;
    }

    fn times_asked(&self) -> usize {
        self.asked.lock().len()
    }

    /// The steps of the results it took, in the order of their names.
    fn taken(&self) -> Vec<String> {
        let mut taken: Vec<String> = self.taken.lock().iter().map(step_named).collect();
        taken.sort();
        taken
    }

    /// The batcher of a probe that reports here.
    async fn batcher(
        &self,
        config: BatcherConfig,
    ) -> Result<ProbeResponseBatcher, Box<dyn std::error::Error>> {
        let app = Router::new()
            .route("/probe-ingest/probe/response/ingest-batch", post(results))
            .route("/probe-ingest/probe/response/ingest", post(results))
            .route(
                "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
                post(|| async { Json(json!({})) }),
            )
            .with_state(self.clone());
        let client = probe_client(&format!("http://{}", serve(app).await?))?;
        Ok(ProbeResponseBatcher::new(client, config))
    }
}

fn step_named(result: &Value) -> String {
    let step = result["monitorStepId"]["value"].as_str();
    step.unwrap_or_default().to_string()
}

async fn results(State(oneuptime): State<OneUptime>, Json(body): Json<Value>) -> StatusCode {
    let batch = body["probeMonitorResponses"].as_array().cloned();
    let results = batch.unwrap_or_else(|| vec![body["probeMonitorResponse"].clone()]);
    let steps: Vec<String> = results.iter().map(step_named).collect();
    let answer = *oneuptime.answer.lock();
    let answer = answer(&steps);
    oneuptime.asked.lock().push(steps);
    if answer == StatusCode::OK {
        oneuptime.taken.lock().extend(results);
    }
    answer
}

async fn wait_for_line(logs: &CapturedLogs, line: &str) -> Result<(), tokio::time::error::Elapsed> {
    wait_until(&|| logs.count(line) == 1).await
}

#[tokio::test]
async fn a_result_goes_with_the_time_of_its_check_when_oneuptime_is_back() -> TestResult {
    let oneuptime = OneUptime::that(is_restarting);
    let batcher = oneuptime.batcher(quick_config()).await?;
    let (logs, _guard) = capture_logs();
    let found = response("daily");
    let checked_at = serde_json::to_value(&found)?["monitoredAt"].clone();
    // The check does not wait with its result.
    batcher
        .enqueue_until_due_again(found, "the daily check", A_DAY)
        .await?;
    let asked = oneuptime.times_asked();
    wait_until(&|| oneuptime.times_asked() >= asked + 3).await?;
    let why = "control-plane HTTP 503 Service Unavailable: empty error response. This probe keeps them until it does, each until its monitor is due again.";
    assert_eq!(logs.count(&format!("{AWAY}: {why}")), 1);
    assert_eq!(logs.count(AWAY), 1);

    oneuptime.now(takes_all);
    wait_for_line(&logs, BACK).await?;
    let again = "OneUptime takes the results of checks again, after ";
    assert_eq!(logs.count(again), 1);
    let taken = oneuptime.taken.lock().clone();
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0]["monitoredAt"], checked_at);
    assert_eq!((batcher.pending_count(), batcher.dropped_count()), (0, 0));

    // The next one goes at once.
    batcher.enqueue(response("next"), "the next check").await?;
    assert_eq!(oneuptime.taken(), ["daily", "next"]);
    assert_eq!((logs.count(AWAY), logs.count(BACK)), (1, 1));
    Ok(())
}

#[tokio::test]
async fn a_result_is_left_out_when_its_monitor_was_checked_again() -> TestResult {
    let oneuptime = OneUptime::that(is_restarting);
    let batcher = oneuptime.batcher(quick_config()).await?;
    let (logs, _guard) = capture_logs();
    for (step, cause) in [
        ("checked twice", "It is down."),
        ("checked once", "It is slow."),
        ("checked twice", ""),
    ] {
        let mut found = response(step);
        found.failure_cause = cause.to_string();
        batcher.enqueue_until_due_again(found, step, A_DAY).await?;
    }
    wait_until(&|| batcher.dropped_count() == 1).await?;
    oneuptime.now(takes_all);
    wait_for_line(
        &logs,
        &format!("{BACK}, without 1 result of checks that said nothing new any more."),
    )
    .await?;
    assert_eq!(oneuptime.taken(), ["checked once", "checked twice"]);
    let taken = oneuptime.taken.lock().clone();
    let twice = taken
        .iter()
        .find(|result| step_named(result) == "checked twice");
    assert_eq!(
        twice.map(|result| &result["failureCause"]),
        Some(&json!(""))
    );
    assert_eq!(batcher.dropped_count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_result_waits_only_until_its_monitor_is_due_again() -> TestResult {
    let oneuptime = OneUptime::that(is_restarting);
    let batcher = oneuptime.batcher(quick_config()).await?;
    let (logs, _guard) = capture_logs();
    let a_second = Some(Duration::from_secs(1));
    let found = response("frequent");
    batcher
        .enqueue_until_due_again(found, "the frequent check", a_second)
        .await?;
    wait_for_line(
        &logs,
        "This probe leaves out 1 result of checks that waited for OneUptime until their monitors were due again",
    )
    .await?;
    assert_eq!((batcher.pending_count(), batcher.dropped_count()), (0, 1));

    oneuptime.now(takes_all);
    batcher.enqueue(response("next"), "the next check").await?;
    assert_eq!(oneuptime.taken(), ["next"]);
    assert_eq!((logs.count(AWAY), logs.count(BACK)), (1, 0));
    Ok(())
}

#[test]
fn no_result_waits_for_longer_than_a_day() {
    for (due_again_in, waits_for) in [
        (None, 60),
        (Some(Duration::from_secs(300)), 300),
        (A_DAY, 86_400),
        (Some(Duration::from_secs(30 * 86_400)), 86_400),
    ] {
        let before = Instant::now();
        let waits = waits_until(due_again_in) - before;
        assert_eq!(waits.as_secs(), waits_for, "{due_again_in:?}");
    }
}

#[tokio::test]
async fn only_the_result_that_oneuptime_fails_on_is_lost() -> TestResult {
    let oneuptime = OneUptime::that(|steps| {
        if steps.iter().any(|step| step == "bad") {
            StatusCode::INTERNAL_SERVER_ERROR
        } else {
            StatusCode::OK
        }
    });
    let config = BatcherConfig {
        flush_interval: Duration::from_millis(20),
        ..quick_config()
    };
    let batcher = oneuptime.batcher(config).await?;
    let (logs, _guard) = capture_logs();
    let found = ["bad", "first", "second"];
    let sent = found.map(|step| batcher.enqueue_until_due_again(response(step), step, A_DAY));
    for sent in join_all(sent).await {
        sent?;
    }
    let of_a_test = response("test");
    let takes_others = async {
        loop {
            let _ = batcher.send_test_result("test-1", &of_a_test).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let lost = "This probe throws away 1 result of checks that OneUptime did not take: control-plane HTTP 500";
    let is_over = || logs.count(lost) == 1 && oneuptime.taken().len() == 2;
    tokio::select! {
        () = takes_others => {}
        waited = wait_until(&is_over) => waited?,
    }
    assert_eq!(oneuptime.taken(), ["first", "second"]);
    assert_eq!((batcher.pending_count(), batcher.dropped_count()), (0, 1));
    Ok(())
}

/// A proxy such as Traefik answers so while no OneUptime runs behind it.
#[tokio::test]
async fn a_result_waits_while_a_proxy_has_no_route_to_oneuptime() -> TestResult {
    let oneuptime = OneUptime::that(|_| StatusCode::NOT_FOUND);
    let batcher = oneuptime.batcher(quick_config()).await?;
    let (logs, _guard) = capture_logs();
    batcher.enqueue(response("s1"), "the check").await?;
    assert_eq!(logs.count(AWAY), 1);
    oneuptime.now(takes_all);
    wait_until(&|| oneuptime.taken() == ["s1"]).await?;
    assert_eq!(batcher.dropped_count(), 0);
    Ok(())
}

#[tokio::test]
async fn as_many_results_wait_as_the_queue_holds() -> TestResult {
    let oneuptime = OneUptime::that(is_restarting);
    let batcher = oneuptime
        .batcher(BatcherConfig {
            max_queue_size: 2,
            // It does not ask again during this test.
            max_retry_delay: Duration::from_secs(60),
            ..quick_config()
        })
        .await?;
    batcher.enqueue(response("s1"), "the first check").await?;
    let asked = oneuptime.times_asked();
    assert_eq!(asked, 4);
    batcher.enqueue(response("s2"), "the second check").await?;
    let refused = batcher.enqueue(response("s3"), "the third check").await;
    assert!(
        matches!(refused, Err(BatcherError::QueueFull { pending: 2, .. })),
        "{refused:?}"
    );
    assert_eq!(oneuptime.times_asked(), asked);
    assert_eq!((batcher.pending_count(), batcher.dropped_count()), (2, 1));
    Ok(())
}

#[tokio::test]
async fn a_probe_that_stops_sends_what_waits_or_says_how_much_is_lost() -> TestResult {
    let lost = "This probe stops while OneUptime does not take the results of checks: 20 of them are lost.";
    let answers = [
        (takes_all as Answer, 20, 0),
        (is_restarting as Answer, 0, 1),
    ];
    for (answer, taken, times_lost) in answers {
        let oneuptime = OneUptime::that(is_restarting);
        let batcher = oneuptime
            .batcher(BatcherConfig {
                batch_size: 1,
                max_retry_delay: Duration::from_secs(60),
                ..quick_config()
            })
            .await?;
        let (logs, _guard) = capture_logs();
        for number in 0..20 {
            let found = response(&format!("s{number}"));
            batcher.enqueue(found, "the check").await?;
        }
        let asked = oneuptime.times_asked();
        oneuptime.now(answer);
        batcher.flush().await;
        assert_eq!(oneuptime.taken().len(), taken);
        assert_eq!(logs.count(lost), times_lost);
        assert_eq!(batcher.pending_count(), 0);
        assert_eq!(batcher.dropped_count(), 20 * times_lost as u64);
        // One answer is enough to know that it takes the others no more than that one.
        let asked = oneuptime.times_asked() - asked;
        assert!(times_lost == 0 || asked <= 4, "{asked}");
    }
    Ok(())
}

#[test]
fn an_answer_says_whether_the_results_may_go_again() {
    let of = |status: StatusCode| {
        Verdict::of(&ProbeClientError::HttpStatus {
            status,
            message: String::new(),
            retry_after: None,
            stated: String::new(),
            retry_after_value: None,
        })
    };
    for (verdict, statuses) in [
        (Verdict::NotNow, [408, 429, 502, 503, 504, 521]),
        (Verdict::Failed, [404, 405, 500, 501, 520, 500]),
        (Verdict::Refused, [400, 401, 403, 413, 422, 302]),
    ] {
        for status in statuses {
            let answered = StatusCode::from_u16(status).map(of);
            assert_eq!(answered.ok(), Some(verdict), "{status}");
        }
    }
    let refused = "connection refused".to_string();
    let not_delivered = ProbeClientError::NotDelivered(refused.clone());
    assert_eq!(Verdict::of(&not_delivered), Verdict::NotNow);
    let transport = ProbeClientError::Transport(refused.clone());
    assert_eq!(Verdict::of(&transport), Verdict::Failed);
    assert_eq!(
        Verdict::of(&ProbeClientError::Config(refused)),
        Verdict::Refused
    );
}

/// Regression test for #21663: when OneUptime cannot be reached at the transport layer
/// (`NotDelivered`/`Transport`, e.g. probe lost its own network), failed (`isOnline == false`)
/// checks are discarded instead of queued for later delivery, while online checks stay queued
/// and HTTP 503 restarts still queue failed checks normally.
#[tokio::test]
async fn transport_unreachable_drops_offline_checks_but_keeps_online_and_restart_503() -> TestResult
{
    // 1. Transport-unreachable OneUptime (closed port): failed checks are dropped, online kept.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let client = probe_client(&format!("http://{closed}"))?;
    let batcher = ProbeResponseBatcher::new(
        client,
        BatcherConfig {
            batch_size: 1,
            max_retry_delay: Duration::from_secs(60),
            ..quick_config()
        },
    );

    let mut first_down = response("down-1");
    first_down.is_online = Some(false);
    batcher
        .enqueue_until_due_again(first_down, "down-1", A_DAY)
        .await?;
    assert_eq!(batcher.pending_count(), 0);
    assert_eq!(batcher.dropped_count(), 1);

    let mut online = response("up-1");
    online.is_online = Some(true);
    batcher
        .enqueue_until_due_again(online, "up-1", A_DAY)
        .await?;
    assert_eq!(batcher.pending_count(), 1);

    // Enqueueing another offline check while OneUptime is still unreachable drops it immediately.
    let mut second_down = response("down-2");
    second_down.is_online = Some(false);
    batcher
        .enqueue_until_due_again(second_down, "down-2", A_DAY)
        .await?;
    assert_eq!(batcher.pending_count(), 1);
    assert_eq!(batcher.dropped_count(), 2);

    // 2. HTTP 503 restart: OneUptime IS reachable over the network, so failed checks wait and
    //    are delivered once OneUptime finishes restarting.
    let (logs, _guard) = capture_logs();
    let oneuptime = OneUptime::that(is_restarting);
    let restart_batcher = oneuptime.batcher(quick_config()).await?;
    let mut private_down = response("private-down");
    private_down.is_online = Some(false);
    restart_batcher
        .enqueue_until_due_again(private_down, "private-down", A_DAY)
        .await?;
    assert_eq!(restart_batcher.pending_count(), 1);
    assert_eq!(restart_batcher.dropped_count(), 0);

    oneuptime.now(takes_all);
    // OneUptime has the result before the probe has its answer, and until then the next one waits.
    wait_for_line(&logs, BACK).await?;
    assert_eq!(oneuptime.taken(), ["private-down"]);
    assert_eq!(restart_batcher.pending_count(), 0);
    assert_eq!(restart_batcher.dropped_count(), 0);

    // 3. Reachable OneUptime delivers private-target offline checks immediately.
    let mut direct_down = response("direct-down");
    direct_down.is_online = Some(false);
    restart_batcher.enqueue(direct_down, "direct-down").await?;
    assert_eq!(oneuptime.taken(), ["direct-down", "private-down"]);
    Ok(())
}
