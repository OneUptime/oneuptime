//! The walk that somebody starts on a network device's page: where it starts and ends, and what it
//! says of a device that is slow, loses an answer or cannot give one.

use super::*;
use crate::test_support::{Refuses, SnmpAgent};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const SYSTEM: &str = "1.3.6.1.2.1.1";
const NAME: &str = "1.3.6.1.2.1.1.5.0";
/// The names of the ports, `ifDescr`.
const PORTS: &str = "1.3.6.1.2.1.2.2.1.2";
const NOT_THERE: &str = "1.3.6.1.4.1.32473.1";

fn port(number: u32) -> String {
    format!("{PORTS}.{number}")
}

/// A switch that says its name, its place and those of its ten ports.
async fn switch() -> std::io::Result<SnmpAgent> {
    let system = [(NAME, "switch-rack-a"), ("1.3.6.1.2.1.1.6.0", "Rack A")];
    let system = system.map(|(oid, text)| (oid.to_string(), text.to_string()));
    let ports = (1..=10).map(|number| (port(number), format!("Port {number}")));
    let holds = system.into_iter().chain(ports);
    let holds = holds.map(|(oid, text)| SnmpVarbind {
        oid,
        value: SnmpValue::OctetString(text.into_bytes()),
    });
    SnmpAgent::holding(holds.collect()).await
}

fn walk_of(root: &str) -> SnmpWalkRequest {
    SnmpWalkRequest {
        root_oid: root.to_string(),
        after_oid: None,
        max_oids: 100,
        time_budget_in_ms: 20_000,
        request_timeout_in_ms: 500,
        max_repetitions: 10,
        pause_between_requests_in_ms: 0,
    }
}

async fn walk(agent: &SnmpAgent, version: &str, request: &SnmpWalkRequest) -> SnmpWalkResult {
    let config = SnmpPollConfig::from_json(&json!({
        "snmpVersion": version, "hostname": "127.0.0.1", "port": agent.address.port(),
        "snmpV3Auth": { "securityLevel": "noAuthNoPriv", "username": "reader" },
    }));
    walk_oid_tree(&config, request).await
}

/// How the walk ended, and where the next one goes on.
fn end(walked: &SnmpWalkResult) -> (&str, Option<&str>) {
    let kind = walked.failure.as_ref().map(|failure| failure.kind.as_str());
    let reason = kind.unwrap_or(walked.stop_reason.as_str());
    (reason, walked.next_oid.as_deref())
}

fn read(walked: &SnmpWalkResult) -> Vec<&str> {
    walked.rows.iter().map(|row| row.oid.as_str()).collect()
}

#[tokio::test]
async fn a_walk_that_starts_at_one_object_reads_it() -> TestResult {
    let agent = switch().await?;
    for version in ["1", "2c", "3"] {
        let walked = walk(&agent, version, &walk_of(NAME)).await;
        assert_eq!(end(&walked), ("complete", None), "{version}");
        assert_eq!(read(&walked), [NAME], "{version}");
        assert_eq!(walked.rows[0].value, json!("switch-rack-a"), "{version}");
        assert_eq!(walked.request_count, 2, "{version}");

        let walked = walk(&agent, version, &walk_of(NOT_THERE)).await;
        assert_eq!(end(&walked), ("complete", None), "{version}");
        assert!(walked.rows.is_empty(), "{version}: {:?}", walked.rows);
    }
    Ok(())
}

#[tokio::test]
async fn a_walk_that_goes_on_does_not_read_its_start_again() -> TestResult {
    let agent = switch().await?;
    let last = port(10);
    let mut request = walk_of(PORTS);
    request.after_oid = Some(last.clone());
    for version in ["1", "2c", "3"] {
        let walked = walk(&agent, version, &request).await;
        assert_eq!(end(&walked), ("complete", None), "{version}");
        assert!(walked.rows.is_empty(), "{version}: {:?}", walked.rows);
        assert_eq!(agent.asked(), [last.as_str()], "{version}");
    }
    Ok(())
}

/// Only a device that answers says that there is nothing where a walk starts.
#[tokio::test]
async fn a_start_that_the_device_refuses_is_empty_and_one_without_an_answer_is_not() -> TestResult {
    let agent = switch().await?;
    agent.refuse(|request| (request.pdu_tag == PDU_GET_REQUEST).then_some((5, 1)));
    let walked = walk(&agent, "2c", &walk_of(NOT_THERE)).await;
    assert_eq!(end(&walked), ("complete", None));
    assert!(walked.rows.is_empty(), "{:?}", walked.rows);

    agent.ignore(|request| request.pdu_tag == PDU_GET_REQUEST);
    let walked = walk(&agent, "2c", &walk_of(NOT_THERE)).await;
    assert_eq!(end(&walked), ("timeout", None));
    Ok(())
}

#[tokio::test]
async fn one_lost_answer_does_not_end_a_walk() -> TestResult {
    let agent = switch().await?;
    let mut request = walk_of(PORTS);
    request.max_repetitions = 4;
    let (fourth, eighth) = (port(4), port(8));
    for version in ["2c", "3"] {
        agent.lose(&fourth, 1);
        let walked = walk(&agent, version, &request).await;
        assert_eq!(end(&walked), ("complete", None), "{version}");
        assert_eq!(walked.rows.len(), 10, "{version}");
        let asked = agent.asked();
        assert_eq!(asked[..4], [PORTS, &fourth, &fourth, &eighth], "{version}");
    }

    // A device that does not answer the same question twice has stopped answering.
    agent.lose(&fourth, 2);
    let walked = walk(&agent, "2c", &request).await;
    assert_eq!(end(&walked), ("timeout", Some(fourth.as_str())));
    assert_eq!(walked.rows.len(), 4);
    assert_eq!(agent.asked(), [PORTS, &fourth, &fourth]);
    Ok(())
}

#[tokio::test]
async fn a_walk_that_fails_at_once_goes_on_from_where_it_began() -> TestResult {
    let agent = switch().await?;
    let mut request = walk_of(PORTS);
    agent.lose(PORTS, 2);
    let walked = walk(&agent, "2c", &request).await;
    assert_eq!(end(&walked), ("timeout", None));

    let fourth = port(4);
    request.after_oid = Some(fourth.clone());
    agent.lose(&fourth, 2);
    let walked = walk(&agent, "2c", &request).await;
    assert_eq!(end(&walked), ("timeout", Some(fourth.as_str())));
    assert!(walked.rows.is_empty(), "{:?}", walked.rows);

    request.after_oid = walked.next_oid;
    let walked = walk(&agent, "2c", &request).await;
    assert_eq!(end(&walked), ("complete", None));
    assert_eq!(walked.rows.len(), 6);
    Ok(())
}

/// Some devices cannot put ten objects into one message, and some have one object that is too big
/// for it alone.
#[tokio::test]
async fn a_device_is_asked_for_fewer_objects_when_its_answer_does_not_fit() -> TestResult {
    const TOO_BIG_FOR: [(Refuses, &str, usize); 3] = [
        (
            |request| (request.error_index > 4).then_some((TOO_BIG, 0)),
            "complete",
            10,
        ),
        (
            |request| (request.error_index > 1).then_some((TOO_BIG, 0)),
            "complete",
            10,
        ),
        (|_| Some((TOO_BIG, 0)), "agentError", 0),
    ];
    let agent = switch().await?;
    for (refuses, reason, rows) in TOO_BIG_FOR {
        agent.refuse(refuses);
        let walked = walk(&agent, "2c", &walk_of(PORTS)).await;
        assert_eq!(end(&walked), (reason, None));
        assert_eq!(walked.rows.len(), rows);
    }
    Ok(())
}

#[tokio::test]
async fn a_walk_asks_for_no_more_than_it_keeps() -> TestResult {
    let agent = switch().await?;
    agent.refuse(|request| (request.error_index > 3).then_some((5, 0)));
    let mut request = walk_of(PORTS);
    request.max_oids = 3;
    let walked = walk(&agent, "2c", &request).await;
    assert_eq!(end(&walked), ("oidLimit", Some(port(3).as_str())));
    assert_eq!(walked.rows.len(), 3);
    Ok(())
}

/// A slow device is walked for as long as the page gives, and the rest of it by the next walk.
#[tokio::test]
async fn a_walk_of_a_slow_device_ends_when_its_time_is_up() -> TestResult {
    let agent = switch().await?;
    agent.take(Duration::from_millis(300));
    let mut request = walk_of(PORTS);
    request.max_repetitions = 2;
    request.time_budget_in_ms = 500;
    request.request_timeout_in_ms = 10_000;
    let walked = walk(&agent, "2c", &request).await;
    let last = walked.rows.last().ok_or("a port")?.oid.clone();
    assert_eq!(end(&walked), ("timeLimit", Some(last.as_str())));
    let asked = agent.asked().len();
    assert_eq!(walked.rows.len(), asked * 2, "every answer was waited for");

    agent.take(Duration::ZERO);
    request.after_oid = walked.next_oid;
    request.time_budget_in_ms = 20_000;
    let rest = walk(&agent, "2c", &request).await;
    assert_eq!(end(&rest), ("complete", None));
    assert_eq!(walked.rows.len() + rest.rows.len(), 10);
    Ok(())
}

/// A device that needs longer than the wait for an answer is asked again meanwhile, and its answer
/// to the first question is still an answer.
#[tokio::test]
async fn an_answer_that_comes_late_is_read() -> TestResult {
    let agent = switch().await?;
    agent.take(Duration::from_millis(1_300));
    let mut request = walk_of(SYSTEM);
    request.request_timeout_in_ms = 1_000;
    let walked = walk(&agent, "2c", &request).await;
    assert_eq!(end(&walked), ("complete", None));
    assert_eq!(walked.rows.len(), 2);
    assert_eq!(agent.asked(), [SYSTEM, SYSTEM]);
    Ok(())
}

#[tokio::test]
async fn a_walk_says_when_the_credentials_do_not_reach_that_far() -> TestResult {
    const REFUSALS: [(Refuses, &str, Option<&str>); 3] = [
        (|_| Some((6, 1)), "authentication", Some("accessDenied")),
        (|_| Some((16, 1)), "authentication", Some("accessDenied")),
        (|_| Some((5, 1)), "agentError", None),
    ];
    let agent = switch().await?;
    for (refuses, kind, reason) in REFUSALS {
        agent.refuse(refuses);
        let walked = walk(&agent, "2c", &walk_of(PORTS)).await;
        let failure = walked.failure.ok_or("a failure")?;
        assert_eq!(failure.kind, kind);
        assert_eq!(failure.authentication_reason.as_deref(), reason);
    }
    Ok(())
}
