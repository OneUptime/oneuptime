//! The project's rules that run in real time are told of an event before it is stored (#18824):
//! whatever stops a poll, or the taking of what a product sends, they judge each event once.

use crate::common::real_time::{
    add_rule, close_queue, fired, open_queue, rename, stored, waiting, NOT_TOLD,
};
use crate::common::stored_jobs::StoredJobs;
use crate::handed_on::{connect_polled, refuse_events, take_events, EVERY_EVENT};
use crate::pushed::{alerts, connect_crowdsec, connections, normalized};
use crate::support::{falcon_alert, minutes_ago, server, text, TestResult};
use crate::waiting::{poll, polled};
use ou_security_rules::real_time::{MAX_LOOKS, REAL_TIME_JOB};

/// Has a worker judge what waits: how many jobs there were.
async fn judge(worker: &StoredJobs) -> TestResult<usize> {
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");
    Ok(ends.len())
}

#[tokio::test]
async fn a_poll_that_cannot_tell_the_rules_stores_nothing_and_the_next_has_each_event_judged(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let worker = StoredJobs::new(&server.deps).await?;
    let (connection, cursor) = connect_polled(&server).await?;
    let rule = add_rule(&server.pool, server.project, "vendorName: CrowdStrike", 1).await?;
    let alerts = vec![falcon_alert("c:ind:1", "high", "db-01", minutes_ago(20))];

    // Nobody can say which rules there are; then the queue takes no events for them.
    for is_queue in [false, true] {
        if is_queue {
            close_queue(&server.pool).await?;
        } else {
            rename(&server.pool, "DetectionRule", "Away").await?;
        }
        let run = polled(&server, connection, alerts.clone()).await?;
        assert_eq!(text(&run, "status"), "failed", "{run}");
        let row = server.connection(connection).await?;
        assert!(text(&row, "lastError").contains(NOT_TOLD), "{row}");
        assert_eq!(text(&row, "cursor"), cursor);
        assert!(server.events().await?.is_empty());
        if is_queue {
            open_queue(&server.pool).await?;
        } else {
            rename(&server.pool, "Away", "DetectionRule").await?;
        }
    }

    // The poll after it finds the alert imported.
    for _ in 0..2 {
        poll(&server, connection, alerts.clone()).await?;
        assert_eq!(server.events().await?.len(), 1);
    }
    let stored = stored(&server.clickhouse, server.project).await?;
    assert_eq!(waiting(&server.pool).await?, stored);
    assert_eq!(judge(&worker).await?, 1);
    assert_eq!(fired(&server.pool, rule).await?, [(1, 1)]);
    Ok(())
}

/// A server that stops after it told the rules, and before it stored the events, leaves a job that
/// finds none.
#[tokio::test]
async fn an_event_that_is_stored_by_the_second_poll_is_judged_once() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let worker = StoredJobs::new(&server.deps).await?;
    let (connection, _) = connect_polled(&server).await?;
    let rule = add_rule(&server.pool, server.project, "vendorName: CrowdStrike", 1).await?;
    let alerts = vec![falcon_alert("c:ind:1", "high", "db-01", minutes_ago(20))];

    refuse_events(&server, EVERY_EVENT).await?;
    let run = polled(&server, connection, alerts.clone()).await?;
    assert_eq!(text(&run, "status"), "failed", "{run}");
    assert_eq!(waiting(&server.pool).await?.len(), 1);
    take_events(&server).await?;
    poll(&server, connection, alerts).await?;
    assert_eq!(server.events().await?.len(), 1);
    assert_eq!(waiting(&server.pool).await?.len(), 2);

    // The first job looks for its event until nobody will store it any more.
    assert_eq!(judge(&worker).await?, MAX_LOOKS as usize + 1);
    assert_eq!(fired(&server.pool, rule).await?, [(1, 1)]);
    Ok(())
}

#[tokio::test]
async fn what_a_product_sent_is_asked_for_again_until_the_rules_can_be_told_of_it() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let worker = StoredJobs::new(&server.deps).await?;
    let connection = connect_crowdsec(&server).await?;
    let rule = add_rule(&server.pool, server.project, "vendorName: CrowdSec", 1).await?;
    let runs = connections(&server);
    let sent = normalized(&alerts());
    let receive = || runs.receive_pushed_alerts(server.project, connection, sent.clone());

    close_queue(&server.pool).await?;
    let why = receive().await.err().unwrap_or_default();
    assert!(why.contains(NOT_TOLD), "{why}");
    assert!(server.events().await?.is_empty());

    open_queue(&server.pool).await?;
    for new in [4, 0] {
        assert_eq!(receive().await?.rows.len(), new);
    }
    let stored = stored(&server.clickhouse, server.project).await?;
    assert_eq!(waiting(&server.pool).await?, stored);
    assert_eq!(judge(&worker).await?, 1);
    assert_eq!(fired(&server.pool, rule).await?, [(1, 4)]);
    Ok(())
}
