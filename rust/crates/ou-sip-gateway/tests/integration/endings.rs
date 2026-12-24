//! How a call ends that nobody takes, or whose connection or sound is gone: what OneUptime is told
//! of it, and that its audio port is free again.

use std::net::UdpSocket;
use std::time::Duration;

use ou_sip_gateway::client::{BridgeStatus, CallOutcome, SipCallInput, SipCallResult, SipClient};
use ou_sip_gateway::transport::SipEndpointConfig;
use ou_sip_gateway::SipTimers;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::in_call::{Conversation, CALLER};
use super::lossy_udp::{put_through, voice};
use crate::common::telephone_system::{Phone, TelephoneSystem, Way, TIMERS};
use crate::common::{eventually, port_of, udp, TestError, TestResult};

const A_SECOND: Duration = Duration::from_secs(1);

/// Calls somebody and reads an alert to them until the call ends.
async fn page(
    endpoint: SipEndpointConfig,
    rings_for: Duration,
) -> Result<SipCallResult, TestError> {
    let input = SipCallInput {
        to: "5001".to_string(),
        message: "Checkout is down".to_string(),
        repeat_count: Some(10_000.0),
        ring_timeout_ms: Some(rings_for.as_secs_f64() * 1_000.0),
        frame_interval_ms: Some(2.0),
        dtmf_timeout_ms: Some(10.0),
        ..SipCallInput::default()
    };
    let client = SipClient::new(endpoint, voice());
    Ok(client.place_call(input).await?)
}

async fn is_free(port: u16) -> bool {
    eventually(A_SECOND, || UdpSocket::bind(("127.0.0.1", port)).is_ok()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_number_is_a_failure_and_a_call_that_is_declined_is_not_answered() -> TestResult {
    let unknown = "the telephone system does not know this number.";
    let failed = (CallOutcome::Failed, BridgeStatus::Failed);
    for (status, reason, (page_is, leg_is), why) in [
        (404, "Not Found", failed, unknown),
        (484, "Address Incomplete", failed, unknown),
        (604, "Does Not Exist Anywhere", failed, unknown),
        (
            603,
            "Decline",
            (CallOutcome::NoAnswer, BridgeStatus::NoAnswer),
            "the call was declined.",
        ),
    ] {
        let system = TelephoneSystem::over_udp(Phone::Refuses(status, reason)).await?;
        let page = page(system.endpoint(), 10 * A_SECOND).await?;
        assert_eq!((page.outcome, page.sip_status_code), (page_is, status));
        assert_eq!(page.status_message, format!("SIP {status} {reason}: {why}"));
        let leg = put_through(&system, &CancellationToken::new()).await;
        assert_eq!((leg.status, leg.sip_status_code), (leg_is, status));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_that_names_no_address_for_its_sound_is_hung_up_on() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let sound = system.telephone().describes("sendrecv");
    let lines = sound.lines().filter(|line| !line.starts_with("c="));
    system.answers_with(&lines.map(|line| format!("{line}\r\n")).collect::<String>());
    let page = page(system.endpoint(), 10 * A_SECOND).await?;
    assert_eq!(page.outcome, CallOutcome::Failed);
    assert_eq!(
        page.status_message,
        "SDP answer is missing remote audio IP or RTP port."
    );
    system.hears(1, "ACK").await?;
    system.hears(1, "BYE").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_ends_with_the_connection_of_its_call() -> TestResult {
    let broke = "The connection to the telephone system broke while the phone rang.";
    for (phone, outcome, why) in [
        (Phone::Rings, CallOutcome::Failed, broke),
        (
            Phone::PicksUp,
            CallOutcome::Answered,
            "Call answered and alert message spoken.",
        ),
    ] {
        let system = TelephoneSystem::over_tcp(phone).await?;
        let port = loop {
            let port = port_of(&*udp().await?)?;
            if port % 2 == 0 {
                break port;
            }
        };
        let endpoint = SipEndpointConfig {
            rtp_port_min: Some(f64::from(port)),
            rtp_port_max: Some(f64::from(port)),
            ..system.endpoint()
        };
        let page = tokio::spawn(page(endpoint, 30 * A_SECOND));
        system.hears(1, "INVITE").await?;
        if outcome == CallOutcome::Answered {
            assert!(system.telephone().hears().await);
        }
        system.breaks_off(None).await;
        let page = timeout(A_SECOND, page).await???;
        assert_eq!((page.outcome, page.status_message.as_str()), (outcome, why));
        assert!(is_free(port).await);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conversation_ends_with_the_connection_of_who_was_called() -> TestResult {
    let system = TelephoneSystem::over_tcp(Phone::PicksUp).await?;
    let endpoint = system.endpoint();
    let talk = Conversation::through(system, endpoint).await?;
    let mut ports = Vec::new();
    for call in [CALLER, &talk.responder] {
        let address = talk.system.gateway_hears_at(Some(call))?;
        let port = address.rsplit(':').next().ok_or("no port")?.parse()?;
        ports.push(port);
    }
    talk.system.breaks_off(Some(&talk.responder)).await;
    timeout(A_SECOND, talk.system.hears(1, "BYE")).await??;
    for port in ports {
        assert!(is_free(port).await);
    }
    Ok(())
}

/// Something is sent now and then by the connection of a call, so that nobody takes it for unused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_connection_of_a_call_is_kept_open() -> TestResult {
    let system = TelephoneSystem::over_tcp(Phone::Rings).await?;
    system.closes_unused(Duration::from_millis(700));
    let page = page(system.endpoint(), 2 * A_SECOND).await?;
    assert_eq!(page.outcome, CallOutcome::NoAnswer, "{page:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conversation_ends_when_nobody_speaks_unless_it_is_on_hold() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let endpoint = SipEndpointConfig {
        timers: SipTimers {
            silent_for: 2 * A_SECOND,
            ..TIMERS
        },
        ..system.endpoint()
    };
    let talk = Conversation::through(system, endpoint).await?;
    let is_held = async |direction: &str| -> TestResult {
        let sound = talk.caller.describes(direction);
        let answer = talk.system.asks("INVITE", Some(CALLER), Some(&sound));
        assert_eq!(answer.await?.code(), 200);
        Ok(())
    };
    is_held("sendonly").await?;
    sleep(4 * A_SECOND).await;
    assert!(talk.system.seen(Way::FromGateway, "BYE").is_empty());

    is_held("sendrecv").await?;
    // Both of them are hung up on.
    talk.system.hears(2, "BYE").await?;
    Ok(())
}
