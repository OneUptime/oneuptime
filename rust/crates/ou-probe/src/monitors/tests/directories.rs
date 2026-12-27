//! A Port step that asks the directory (LDAP) behind the port: it is up only when the directory
//! has answered (#14359).

use super::*;
use crate::wire::RequestFailedPhase;
use ou_testkit::FailureSentences;
use ou_tls::testing::Server;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The answer of a directory that shows its root entry to nobody.
const ANSWER: &[u8] = b"\x30\x0c\x02\x01\x01\x65\x07\x0a\x01\x00\x04\x00\x04\x00";

/// A server that takes every connection. It answers the first ones with `answers` in turn and
/// the later ones with the last: `None` says nothing until the probe hangs up.
async fn server(
    answers: &'static [Option<&'static [u8]>],
) -> Result<Server, crate::test_support::BoxError> {
    let connections = AtomicUsize::new(0);
    Server::start(move |mut stream| {
        let nth = connections.fetch_add(1, Ordering::Relaxed);
        let answer = answers.get(nth).or(answers.last()).copied().flatten();
        async move {
            let Some(answer) = answer else {
                let _ = stream.read_to_end(&mut Vec::new()).await;
                return;
            };
            let _ = stream.read(&mut [0; 64]).await;
            let _ = stream.write_all(answer).await;
        }
    })
    .await
}

fn step(server: &Server, retries: u32) -> Value {
    json!({
        "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
        "monitorDestinationPort": { "_type": "Port", "value": server.port() },
        "requireLdapAnswer": true,
        "requestTimeoutInMs": 500,
        "retryCount": retries,
    })
}

#[tokio::test]
async fn only_a_step_that_requires_an_answer_finds_a_directory_that_hangs() -> TestResult {
    let hangs = server(&[None]).await?;
    let exec = executor()?;
    for (option, requires_answer) in [
        (json!(true), true),
        (json!(false), false),
        (json!(null), false),
        (json!("true"), false),
        (json!(1), false),
        (json!({}), false),
    ] {
        let mut step = step(&hangs, 0);
        step["requireLdapAnswer"] = option.clone();
        let checked = run_step(&exec, "Port", step).await?;
        assert_eq!(checked.is_online, Some(!requires_answer), "{option:?}");
        assert_eq!(checked.is_timeout, Some(requires_answer), "{option:?}");
        assert_eq!(
            checked.monitor_destination_port,
            Some(TaggedPort(hangs.port()))
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_directory_that_does_not_answer_is_down_and_the_check_says_what_it_did() -> TestResult {
    use RequestFailedPhase::{RequestTimeout, ServerResponse};
    const UNAVAILABLE: &[u8] = b"\x30\x0c\x02\x01\x01\x65\x07\x0a\x01\x34\x04\x00\x04\x00";
    let meanings = FailureSentences::read()?.meanings;
    let exec = executor()?;
    for (server, why, phase) in [
        (
            server(&[None]).await?,
            "but no LDAP answer came within 0.5 seconds.",
            RequestTimeout,
        ),
        (
            server(&[Some(b"")]).await?,
            "but the server closed it without an LDAP answer.",
            ServerResponse,
        ),
        (
            server(&[Some(b"HTTP/1.1 400 Bad Request\r\n\r\n")]).await?,
            "but what the server answered is not LDAP.",
            ServerResponse,
        ),
        (
            server(&[Some(UNAVAILABLE)]).await?,
            "but the directory answered that it cannot serve requests (LDAP result code 52).",
            ServerResponse,
        ),
    ] {
        let checked = run_step(&exec, "Port", step(&server, 1)).await?;
        let why = format!("The port took the connection, {why}");
        assert_eq!(checked.is_online, Some(false), "{why}");
        assert_eq!(checked.is_timeout, Some(phase == RequestTimeout), "{why}");
        assert_eq!(checked.failure_cause, why);
        assert_eq!(
            (checked.response_time_in_ms, checked.port_timings),
            (None, None)
        );
        let attempts = checked.probe_attempts.ok_or("no attempts")?;
        let said = attempts
            .iter()
            .map(|attempt| attempt.failure_cause.as_deref());
        assert_eq!(said.collect::<Vec<_>>(), [Some(&*why); 2]);
        let details = checked.request_failed_details.ok_or("no details")?;
        assert_eq!(details.failed_phase, phase, "{why}");
        // In the Dashboard's own words, which it shows in the reader's language.
        assert_eq!(
            Some(&details.error_description),
            meanings.get("PortNoLdapAnswer")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_directory_that_answers_a_retry_is_up() -> TestResult {
    let exec = executor()?;
    let hangs_once = server(&[None, Some(ANSWER)]).await?;
    let checked = run_step(&exec, "Port", step(&hangs_once, 1)).await?;
    assert_eq!(
        (checked.is_online, checked.total_attempts),
        (Some(true), Some(2))
    );
    assert_eq!(checked.failure_cause, "");
    let attempts = checked.probe_attempts.ok_or("no attempts")?;
    let online = attempts.iter().map(|attempt| attempt.is_online);
    assert_eq!(online.collect::<Vec<_>>(), [false, true]);
    Ok(())
}

/// The page and the criteria call it the time of the connection.
#[tokio::test]
async fn the_time_that_the_directory_takes_is_not_one_of_the_connection() -> TestResult {
    const TAKES: Duration = Duration::from_secs(2);
    let slow = Server::start(|mut stream| async move {
        let _ = stream.read(&mut [0; 64]).await;
        tokio::time::sleep(TAKES).await;
        let _ = stream.write_all(ANSWER).await;
    })
    .await?;
    let mut step = step(&slow, 0);
    step["requestTimeoutInMs"] = json!(30_000);
    let checked = run_step(&executor()?, "Port", step).await?;
    assert_eq!(checked.is_online, Some(true));
    let took = checked.response_time_in_ms.ok_or("no time")?;
    assert!(took < TAKES.as_secs_f64() * 1000.0, "{took} ms");
    let timings = checked.port_timings.ok_or("no timings")?;
    assert_eq!(timings.total_connection_in_ms, Some(took));
    Ok(())
}
