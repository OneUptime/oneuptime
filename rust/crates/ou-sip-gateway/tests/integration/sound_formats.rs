//! Which sound the two ends of a call agree on, and when: a telephone system may leave the first
//! word on that to the gateway (RFC 3261, 13.2.1), and the gateway speaks G.711 alone.

use std::time::Duration;

use ou_sip_gateway::client::{CallOutcome, SipCallInput};
use ou_sip_gateway::sdp::parse_sdp_answer;
use ou_sip_gateway::srtp::SipSrtpMode;
use ou_sip_gateway::transport::SipEndpointConfig;
use serde_json::json;

use super::lossy_udp::{answering, calling_by, client};
use crate::common::telephone_system::Way::ToGateway;
use crate::common::telephone_system::{Fate, Phone, Telephone, TelephoneSystem};
use crate::common::{eventually, port_of, udp, HttpRecorder, TestError, TestResult};

const CALLER: &str = "caller@example.com";

/// OneUptime, which greets each caller.
async fn greets() -> Result<HttpRecorder, TestError> {
    let oneuptime = HttpRecorder::start().await?;
    oneuptime.respond_with(|_, _| {
        json!([{"action": "say", "text": "You have reached the people on call."}]).to_string()
    });
    Ok(oneuptime)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_whose_telephone_system_leaves_the_first_word_is_greeted() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = greets().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    let caller = Telephone::new().await?;
    system.confirms_with(&caller.describes("sendrecv"));
    system.next(
        100,
        "ACK",
        ToGateway,
        Fate::Late(Duration::from_millis(400)),
    );

    let taken = system.call_with(address, CALLER, None).await?;
    assert_eq!(taken.code(), 200);
    let offer = &taken.body;
    assert!(offer.contains(" RTP/AVP 0 8 101\r\n"), "{offer}");
    // The greeting waits for the caller's own description.
    assert!(caller.hears_nothing().await);
    assert!(oneuptime.recorded().is_empty());
    assert!(caller.hears().await, "{:?}", system.all());
    assert_eq!(oneuptime.recorded().len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_gateway_says_first_has_its_keys() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = greets().await?;
    for (mode, profile, keys) in [
        (SipSrtpMode::Off, "RTP/AVP", 0),
        (SipSrtpMode::Optional, "RTP/AVP", 2),
        (SipSrtpMode::Required, "RTP/SAVP", 2),
    ] {
        let endpoint = SipEndpointConfig {
            srtp_mode: Some(mode),
            ..system.endpoint()
        };
        let (_gateway, address) = calling_by(endpoint, &oneuptime, None).await?;
        let taken = system.call_with(address, mode.as_str(), None).await?;
        let offer = parse_sdp_answer(&taken.body)?;
        let offered = (offer.media_protocol.as_str(), offer.crypto_attributes.len());
        assert_eq!(offered, (profile, keys));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_that_is_confirmed_without_an_answer_ends() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = greets().await?;
    let port = loop {
        let port = port_of(&*udp().await?)?;
        if port % 2 == 0 {
            break port;
        }
    };
    let (_gateway, address) = answering(&system, &oneuptime, Some(port)).await?;
    assert_eq!(system.call_with(address, CALLER, None).await?.code(), 200);
    system.hears(1, "BYE").await?;
    assert!(oneuptime.recorded().is_empty());
    let is_free = || std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok();
    assert!(eventually(Duration::from_secs(5), is_free).await);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_without_g711_is_refused_or_ended() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let oneuptime = greets().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    let others = Telephone::new().await?.describes("sendrecv").replace(
        "RTP/AVP 0 8 101\r\n",
        "RTP/AVP 9 18 96 101\r\na=rtpmap:96 opus/48000/2\r\n",
    );
    let refused = system.call_with(address, CALLER, Some(&others)).await?;
    assert_eq!(refused.code(), 488);
    assert!(oneuptime.recorded().is_empty());

    system.answers_with(&others);
    let input = SipCallInput {
        to: "5001".to_string(),
        message: "Checkout is down".to_string(),
        ..SipCallInput::default()
    };
    let page = client(&system).place_call(input).await?;
    assert_eq!(
        (page.outcome, page.sip_status_code),
        (CallOutcome::Failed, 488)
    );
    assert!(
        page.status_message
            .ends_with("other sound formats: G722, G729, opus."),
        "{page:?}"
    );
    system.hears(1, "ACK").await?;
    system.hears(1, "BYE").await?;
    Ok(())
}
