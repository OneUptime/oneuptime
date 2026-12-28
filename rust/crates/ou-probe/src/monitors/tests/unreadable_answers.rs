//! A check whose own code fails on what its target answers has failed, like any other whose
//! target gave no answer it can use: after its retries, with a cause that says whose answer it was.

use super::*;
use crate::test_support::{capture_logs, PanickingResolver};
use crate::wire::ProbeAttempt;

/// The host [`PanickingResolver`] fails on.
const HOST: &str = "panics.example.com";
const TIMEOUT: Duration = Duration::from_secs(5);

/// Asserts that `attempts` are two that failed for `cause`.
fn assert_failed_twice(attempts: &[ProbeAttempt], cause: &str) {
    let said: Vec<_> = attempts
        .iter()
        .map(|attempt| (attempt.is_online, attempt.failure_cause.as_deref()))
        .collect();
    assert_eq!(said, [(false, Some(cause)); 2]);
}

#[tokio::test]
async fn a_check_that_cannot_read_an_answer_is_tried_again_and_has_failed() -> TestResult {
    let (logs, _guard) = capture_logs();
    let resolver = &PanickingResolver;

    let server = "The server sent an answer that the probe could not read.";
    let wanted = PortAnswer::Connection;
    let port = check_port_with_resolver(resolver, HOST, 443, TIMEOUT, 1, wanted).await;
    assert!(!port.is_online && !port.is_timeout);
    assert_eq!(port.failure_cause, server);
    assert_eq!(port.total_attempts, 2);
    assert_failed_twice(&port.probe_attempts, server);

    let request = SslCheckRequest {
        host: HOST,
        port: 443,
        timeout: TIMEOUT,
        retries: 1,
        trusted_cas: &TrustedCas::default(),
        proxy: &ProbeProxy::default(),
        revocation: None,
    };
    let certificate = check_certificate_with_resolver(resolver, request).await;
    assert!(!certificate.is_online);
    assert_eq!(certificate.is_timeout, Some(false));
    assert_eq!(certificate.failure_cause, server);
    assert_failed_twice(&certificate.probe_attempts, server);

    let time_server = "The time server sent an answer that the probe could not read.";
    let time = query_ntp(resolver, HOST, 123, TIMEOUT, 1, None)
        .await
        .ok_or("the check reported nothing")?;
    assert!(!time.is_online);
    assert_eq!(time.failure_cause, format!("{time_server} Tried 2 times."));
    assert_failed_twice(&time.probe_attempts.unwrap_or_default(), time_server);

    let program = PingProgram::default();
    let check = PingCheck {
        program: &program,
        resolver: Some(resolver),
        echoes: Echoes::OF_A_CHECK,
        timeout: TIMEOUT,
        retries: 1,
        monitor_id: Some("mon-1"),
        online_check: None,
    };
    let target = PingTarget::new(HOST).ok_or("no target")?;
    let pinged = ping(&target, check)
        .await
        .ok_or("the check reported nothing")?;
    let host = "Error: The host sent an answer that the probe could not read. Monitor ID: mon-1";
    assert!(!pinged.is_online);
    assert!(!pinged.is_timeout);
    assert_eq!(pinged.failure_cause, host);
    assert_failed_twice(&pinged.probe_attempts, host);

    // The log says what happened in each of them.
    let why = "an error in OneUptime's code: index out of bounds";
    assert_eq!(logs.count(why), 8, "{logs:?}");
    Ok(())
}

#[tokio::test]
async fn a_probe_without_a_network_says_nothing_of_a_check_that_cannot_read_an_answer() -> TestResult
{
    let offline = OnlineCheck::asking(Vec::new()).connecting(Vec::new());
    let time = query_ntp(&PanickingResolver, HOST, 123, TIMEOUT, 0, Some(&offline)).await;
    assert_eq!(time, None);
    Ok(())
}
