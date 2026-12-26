//! What becomes of a call that nobody takes in time: its phone stops ringing, and somebody who
//! picks up all the same is heard out or hung up on (RFC 3261, 9 and 13.2.2.4).

use std::time::Duration;

use ou_sip_gateway::client::{CallOutcome, SipCallInput, SipCallResult};

use super::lossy_udp::client;
use crate::common::telephone_system::Way::{FromGateway, ToGateway};
use crate::common::telephone_system::{branch, Phone, TelephoneSystem};
use crate::common::{TestError, TestResult};

/// A telephone system over UDP, and one over TCP.
async fn over_both(phone: Phone) -> Result<[TelephoneSystem; 2], TestError> {
    Ok([
        TelephoneSystem::over_udp(phone).await?,
        TelephoneSystem::over_tcp(phone).await?,
    ])
}

/// Reads an alert to somebody, whose phone rings for a moment.
async fn page(system: &TelephoneSystem) -> Result<SipCallResult, TestError> {
    let input = SipCallInput {
        to: "5001".to_string(),
        message: "Checkout is down".to_string(),
        ring_timeout_ms: Some(300.0),
        frame_interval_ms: Some(1.0),
        dtmf_timeout_ms: Some(10.0),
        ..SipCallInput::default()
    };
    Ok(client(system).place_call(input).await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_nobody_takes_is_taken_back() -> TestResult {
    for system in over_both(Phone::Rings).await? {
        let page = page(&system).await?;
        assert_eq!(
            (page.outcome, page.sip_status_code),
            (CallOutcome::NoAnswer, 408)
        );
        let invite = system.hears(1, "INVITE").await?.remove(0);
        let cancel = system.hears(1, "CANCEL").await?.remove(0);
        // It names the INVITE it takes back.
        assert_eq!(cancel.request_uri, invite.request_uri);
        assert_eq!(branch(&cancel), branch(&invite));
        assert_eq!(cancel.header("cseq"), Some("1 CANCEL"));
        // That the call is refused now is confirmed as a part of the INVITE.
        let ack = system.hears(1, "ACK").await?.remove(0);
        assert_eq!(system.seen(ToGateway, "487 INVITE").len(), 1);
        assert_eq!(branch(&ack), branch(&invite));
        assert!(system.seen(FromGateway, "BYE").is_empty());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn somebody_who_picks_up_as_the_ring_time_ends_hears_the_alert() -> TestResult {
    for system in over_both(Phone::PicksUpWhenTakenBack(Duration::ZERO)).await? {
        let page = page(&system).await?;
        assert_eq!(page.outcome, CallOutcome::Answered, "{page:?}");
        system.hears(1, "CANCEL").await?;
        system.hears(1, "ACK").await?;
        assert!(system.telephone().has_heard_something());
        system.hears(1, "BYE").await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn somebody_who_picks_up_when_the_call_is_over_is_hung_up_on() -> TestResult {
    let late = Phone::PicksUpWhenTakenBack(Duration::from_millis(2_300));
    for system in over_both(late).await? {
        let page = page(&system).await?;
        assert_eq!(page.outcome, CallOutcome::NoAnswer, "{page:?}");
        system.hears(1, "ACK").await?;
        system.hears(1, "BYE").await?;
        assert!(!system.telephone().has_heard_something());
    }
    Ok(())
}
