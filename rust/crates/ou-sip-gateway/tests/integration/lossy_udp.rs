//! Over UDP a message can be lost, come twice or come late. Whatever becomes of one: the phone the
//! gateway calls rings, its callers are answered, and both sides know when a call begins and ends
//! (RFC 3261, 9, 13 and 17).

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ou_sip_gateway::client::{
    BridgeStatus, CallOutcome, SipBridgeLegInput, SipBridgeLegResult, SipCallInput, SipCallResult,
    SipClient,
};
use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::registrar::{SipRegistrar, SipRegistrarConfig};
use ou_sip_gateway::rtp::RtpSession;
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sip_message::{extract_tag_from_header, SipMessage};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use serde_json::json;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::common::telephone_system::Way::{FromGateway, ToGateway};
use crate::common::telephone_system::{branch, Fate, Phone, TelephoneSystem, TIMERS};
use crate::common::{eventually, port_of, post_json, udp, HttpRecorder, TestError, TestResult};

pub(super) fn voice() -> Arc<TtsEngine> {
    Arc::new(TtsEngine::new(TtsEngineConfig {
        engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..TtsEngineConfig::default()
    }))
}

pub(super) fn client(system: &TelephoneSystem) -> SipClient {
    SipClient::new(system.endpoint(), voice())
}

/// Calls somebody and reads an alert to them.
async fn page(system: &TelephoneSystem) -> Result<SipCallResult, TestError> {
    let input = SipCallInput {
        to: "5001".to_string(),
        message: "Checkout is down".to_string(),
        frame_interval_ms: Some(1.0),
        dtmf_timeout_ms: Some(10.0),
        ..SipCallInput::default()
    };
    Ok(client(system).place_call(input).await?)
}

/// Calls somebody for a caller, who stays on the line until `hangs_up`.
pub(super) async fn put_through(
    system: &TelephoneSystem,
    hangs_up: &CancellationToken,
) -> SipBridgeLegResult {
    let caller = RtpSession::new();
    client(system)
        .dial_bridge_leg(SipBridgeLegInput {
            to: "5001".to_string(),
            from: None,
            timeout_seconds: 10.0,
            caller_rtp: &caller,
            abort: Some(hangs_up.clone()),
        })
        .await
}

/// Calls somebody for a caller who hangs up once `when` has come.
async fn put_through_until<T>(
    system: &TelephoneSystem,
    when: impl std::future::Future<Output = T>,
) -> (SipBridgeLegResult, T) {
    let hangs_up = CancellationToken::new();
    tokio::join!(put_through(system, &hangs_up), async {
        let come = when.await;
        hangs_up.cancel();
        come
    })
}

/// How often the gateway has sent a message, once it sends it no more.
async fn times_in_all(system: &TelephoneSystem, kind: &str) -> Result<usize, TestError> {
    let count = || system.seen(FromGateway, kind).len();
    for _ in 0..20 {
        let before = count();
        // Longer than any pause.
        sleep(TIMERS.longest_pause + Duration::from_millis(150)).await;
        if count() == before {
            return Ok(before);
        }
    }
    Err(format!("{kind} is sent without end: {:?}", system.all()).into())
}

/// Whether all of `messages` are one and the same.
pub(super) fn is_repeated(messages: &[SipMessage]) -> bool {
    messages.windows(2).all(|pair| pair[0] == pair[1])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_phone_rings_also_when_the_first_invites_are_lost() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    system.next(2, "INVITE", FromGateway, Fate::Lost);
    let paged = page(&system).await?;
    assert_eq!(paged.outcome, CallOutcome::Answered, "{paged:?}");
    assert!(times_in_all(&system, "INVITE").await? >= 3);
    assert!(is_repeated(&system.seen(FromGateway, "INVITE")));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_telephone_system_that_says_nothing_is_a_failure_and_not_an_unanswered_call() -> TestResult
{
    let system = TelephoneSystem::over_udp(Phone::IsNotThere).await?;
    let paged = page(&system).await?;
    assert_eq!(paged.outcome, CallOutcome::Failed);
    assert_eq!(paged.sip_status_code, 408);
    let port = system.endpoint().pbx_port;
    assert_eq!(
        paged.status_message,
        format!("The telephone system at 127.0.0.1:{port} did not answer for 2 seconds.")
    );
    // Nobody is called any more after that.
    let asked = system.seen(FromGateway, "INVITE").len();
    assert!((3..=5).contains(&asked), "{asked}");
    assert_eq!(times_in_all(&system, "INVITE").await?, asked);

    let leg = put_through(&system, &CancellationToken::new()).await;
    assert_eq!(leg.status, BridgeStatus::Failed);
    assert_eq!(leg.sip_status_code, 408);
    assert!(!leg.caller_hung_up);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_200_ok_is_confirmed() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    system.next(2, "ACK", FromGateway, Fate::Lost);
    page(&system).await?;
    let acks = system.hears(3, "ACK").await?;
    assert!(is_repeated(&acks), "{acks:?}");

    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    system.next(2, "ACK", FromGateway, Fate::Lost);
    let (leg, acks) = put_through_until(&system, system.hears(3, "ACK")).await;
    assert_eq!(leg.status, BridgeStatus::Completed);
    assert!(is_repeated(&acks?));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bye_is_sent_until_it_is_answered() -> TestResult {
    for is_page in [true, false] {
        let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
        system.next(2, "BYE", FromGateway, Fate::Lost);
        system.next(1, "200 BYE", ToGateway, Fate::Lost);
        if is_page {
            page(&system).await?;
        } else {
            let (leg, _) = put_through_until(&system, system.hears(1, "ACK")).await;
            assert_eq!(leg.status, BridgeStatus::Completed);
            assert!(leg.caller_hung_up);
        }
        let byes = system.hears(4, "BYE").await?;
        assert!(is_repeated(&byes), "{byes:?}");
        times_in_all(&system, "BYE").await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_stops_ringing_also_when_the_first_cancel_is_lost() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    system.next(1, "CANCEL", FromGateway, Fate::Lost);
    let rings = || !system.seen(ToGateway, "180 INVITE").is_empty();
    let (leg, _) = put_through_until(&system, eventually(Duration::from_secs(10), rings)).await;
    assert_eq!(leg.status, BridgeStatus::Canceled);
    assert!(leg.caller_hung_up);

    let cancels = system.hears(2, "CANCEL").await?;
    assert!(is_repeated(&cancels), "{cancels:?}");
    // It and the confirmation that the call is over belong to the INVITE.
    let invites = system.seen(FromGateway, "INVITE");
    let ended = system.hears(1, "ACK").await?;
    assert_eq!(branch(&cancels[0]), branch(&invites[0]));
    assert_eq!(branch(&ended[0]), branch(&invites[0]));
    times_in_all(&system, "CANCEL").await?;
    Ok(())
}

/// A CANCEL that overtakes its INVITE would take nothing back (RFC 3261, 9.1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_is_taken_back_once_the_telephone_system_has_it() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    system.next(1, "INVITE", FromGateway, Fate::Lost);
    let (leg, _) = put_through_until(&system, system.hears(1, "INVITE")).await;
    assert_eq!(leg.status, BridgeStatus::Canceled);

    system.hears(1, "ACK").await?;
    let all = system.all();
    let first = |way, kind: &str| all.iter().position(|(goes, of)| *goes == way && of == kind);
    let (has_it, taken_back) = (first(ToGateway, "100 INVITE"), first(FromGateway, "CANCEL"));
    assert!(has_it.is_some() && has_it < taken_back, "{all:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn somebody_who_picks_up_when_the_caller_has_gone_is_hung_up_on() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    system.next(
        20,
        "200 INVITE",
        ToGateway,
        Fate::Late(Duration::from_millis(200)),
    );
    let (leg, _) = put_through_until(&system, system.hears(1, "INVITE")).await;
    assert_eq!(leg.status, BridgeStatus::Canceled);
    system.hears(1, "ACK").await?;
    system.hears(1, "BYE").await?;
    times_in_all(&system, "ACK").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_phone_that_is_picked_up_is_hung_up_on_at_once() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUpTwice).await?;
    let (leg, byes) = put_through_until(&system, system.hears(1, "BYE")).await;
    assert_eq!(leg.status, BridgeStatus::Completed);
    let tag = |message: &SipMessage| extract_tag_from_header(message.header("to"));
    // The first one who picks up talks to the caller.
    let talks = tag(&system.seen(FromGateway, "ACK")[0]);
    assert_ne!(tag(&byes?[0]), talks);
    let byes = system.hears(2, "BYE").await?;
    assert_eq!(byes.iter().map(tag).collect::<BTreeSet<_>>().len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_is_confirmed_as_a_part_of_its_invite() -> TestResult {
    let refuses = Phone::Refuses(486, "Busy Here");
    // The first refusal asks for the password.
    let system = TelephoneSystem::start(SipTransportKind::Udp, refuses, true).await?;
    system.next(1, "ACK", FromGateway, Fate::Lost);
    let paged = page(&system).await?;
    assert_eq!(paged.outcome, CallOutcome::Busy);
    assert_eq!(paged.sip_status_code, 486);

    assert!(times_in_all(&system, "ACK").await? >= 3);
    let branches = |kind: &str| -> BTreeSet<String> {
        let sent = system.seen(FromGateway, kind);
        sent.iter()
            .map(|message| branch(message).to_string())
            .collect()
    };
    assert_eq!(branches("INVITE").len(), 2);
    assert_eq!(branches("ACK"), branches("INVITE"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_that_hangs_up_is_answered_each_time() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    system.next(2, "200 BYE", FromGateway, Fate::Lost);
    let stays = CancellationToken::new();
    let (leg, is_answered) = tokio::join!(put_through(&system, &stays), async {
        system.hears(1, "ACK").await?;
        Ok::<_, TestError>(system.hang_up().await)
    });
    assert!(is_answered?);
    assert_eq!(leg.status, BridgeStatus::Completed);
    assert!(!leg.caller_hung_up);
    let answers = system.seen(FromGateway, "200 BYE");
    assert!(
        answers.len() >= 3 && is_repeated(&answers),
        "{:?}",
        system.all()
    );
    assert_eq!(times_in_all(&system, "BYE").await?, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn over_tcp_nothing_is_sent_a_second_time() -> TestResult {
    let system = TelephoneSystem::over_tcp(Phone::PicksUp).await?;
    system.next(9, "BYE", FromGateway, Fate::Lost);
    assert_eq!(page(&system).await?.outcome, CallOutcome::Answered);
    system.hears(1, "BYE").await?;
    assert_eq!(times_in_all(&system, "BYE").await?, 1);
    assert_eq!(system.seen(FromGateway, "INVITE").len(), 1);

    let system = TelephoneSystem::over_tcp(Phone::IsNotThere).await?;
    let paged = page(&system).await?;
    assert_eq!(paged.outcome, CallOutcome::Failed, "{paged:?}");
    assert_eq!(system.seen(FromGateway, "INVITE").len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_registration_and_a_check_of_the_telephone_system_outlast_a_lost_message() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    system.next(1, "OPTIONS", FromGateway, Fate::Lost);
    system.next(1, "200 REGISTER", ToGateway, Fate::Lost);
    assert!(client(&system).ping_options(5_000).await?.ok);
    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: system.endpoint(),
        ..SipRegistrarConfig::default()
    });
    assert!(registrar.register_once().await);
    for kind in ["OPTIONS", "REGISTER"] {
        let sent = system.hears(2, kind).await?;
        assert!(is_repeated(&sent), "{sent:?}");
    }
    Ok(())
}

/// A gateway that answers the callers `system` brings it and asks `oneuptime` what to do with
/// them, and where it is. It has one port for the sound when `port` names it.
pub(super) async fn answering(
    system: &TelephoneSystem,
    oneuptime: &HttpRecorder,
    port: Option<u16>,
) -> Result<(SipInboundServer, SocketAddr), TestError> {
    calling_by(system.endpoint(), oneuptime, port).await
}

/// The same for a gateway that places its calls with `endpoint`.
pub(super) async fn calling_by(
    endpoint: SipEndpointConfig,
    oneuptime: &HttpRecorder,
    port: Option<u16>,
) -> Result<(SipInboundServer, SocketAddr), TestError> {
    let is_udp = endpoint.transport == SipTransportKind::Udp;
    let gateway = SipInboundServer::new(SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: 0,
        transport: SipInboundTransportMode::Both,
        local_ip: Some("127.0.0.1".to_string()),
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: format!("{}/voice", oneuptime.base_url),
        gateway_secret: None,
        outbound_sip: Some(endpoint),
        rtp_port_min: port.map(f64::from),
        rtp_port_max: port.map(f64::from),
        srtp_mode: None,
        frame_interval_ms: Some(1.0),
        tts: voice(),
    });
    let (over_udp, over_tcp) = gateway.start().await?;
    let port = if is_udp { over_udp } else { over_tcp };
    Ok((gateway, SocketAddr::from(([127, 0, 0, 1], port))))
}

/// OneUptime, which has each caller put through to somebody.
pub(super) async fn puts_through() -> Result<HttpRecorder, TestError> {
    let oneuptime = HttpRecorder::start().await?;
    oneuptime.respond_with(|_, _| {
        json!([{"action": "dial", "to": "5001", "timeoutSeconds": 20}]).to_string()
    });
    Ok(oneuptime)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_is_answered_and_hung_up_on_until_the_telephone_system_has_heard_it() -> TestResult
{
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = HttpRecorder::start().await?;
    oneuptime.respond_with(|_, _| json!([{"action": "hangup"}]).to_string());
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    system.next(2, "ACK", ToGateway, Fate::Lost);
    system.next(2, "BYE", FromGateway, Fate::Lost);
    assert_eq!(
        system.call(address, "caller@example.com").await?.code(),
        200
    );

    let byes = system.hears(3, "BYE").await?;
    assert!(is_repeated(&byes), "{byes:?}");
    let answers = system.seen(FromGateway, "200 INVITE");
    assert!(
        answers.len() >= 3 && is_repeated(&answers),
        "{:?}",
        system.all()
    );
    times_in_all(&system, "BYE").await?;
    assert_eq!(oneuptime.recorded().len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_that_is_never_confirmed_ends_and_its_audio_port_is_free_again() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = puts_through().await?;
    let port = loop {
        let port = port_of(&*udp().await?)?;
        if port % 2 == 0 {
            break port;
        }
    };
    let (_gateway, address) = answering(&system, &oneuptime, Some(port)).await?;
    system.next(99, "ACK", ToGateway, Fate::Lost);
    system.call(address, "first@example.com").await?;
    system.hears(1, "BYE").await?;
    assert!(system.seen(FromGateway, "200 INVITE").len() >= 3);
    assert!(oneuptime.recorded().is_empty(), "nobody was there");

    let next = system.call(address, "second@example.com").await?;
    assert_eq!(next.code(), 200, "{next:?}");
    Ok(())
}

/// The sound of their phone shows that the caller has the answer, where no ACK finds the gateway.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_who_is_heard_is_put_through_without_a_confirmation() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = puts_through().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    system.next(99, "ACK", ToGateway, Fate::Lost);
    system.call(address, "caller@example.com").await?;
    system.speak().await?;
    system.hears(1, "INVITE").await?;
    sleep(TIMERS.waits_for + Duration::from_millis(300)).await;
    assert!(system.seen(FromGateway, "BYE").is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_that_comes_again_gets_the_answer_it_had() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = puts_through().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    system.call(address, "caller@example.com").await?;
    system.hears(1, "INVITE").await?;
    system.next(2, "200 BYE", FromGateway, Fate::Lost);
    assert!(system.caller_hangs_up("caller@example.com").await);
    let answers = system.seen(FromGateway, "200 BYE");
    assert!(
        answers.len() >= 3 && is_repeated(&answers),
        "{:?}",
        system.all()
    );
    // The phone that rang for them has stopped.
    system.hears(1, "CANCEL").await?;

    // A call that does not say where it wants to hear is refused, until that is confirmed.
    system.next(2, "ACK", ToGateway, Fate::Lost);
    let sound = "v=0\r\nm=audio 4000 RTP/AVP 0\r\n";
    let refused = system
        .call_with(address, "refused@example.com", Some(sound))
        .await?;
    assert_eq!(refused.code(), 488);
    let refusals = system.hears(3, "488 INVITE").await?;
    assert!(is_repeated(&refusals), "{refusals:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_over_tcp_is_answered_and_hung_up_on_once() -> TestResult {
    let system = TelephoneSystem::over_tcp(Phone::Rings).await?;
    let oneuptime = puts_through().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    system.next(99, "ACK", ToGateway, Fate::Lost);
    system.next(99, "BYE", FromGateway, Fate::Lost);
    system.call(address, "caller@example.com").await?;
    system.hears(1, "BYE").await?;
    assert_eq!(times_in_all(&system, "BYE").await?, 1);
    assert_eq!(system.seen(FromGateway, "200 INVITE").len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gateway_that_stops_hangs_up_on_everybody_also_when_a_bye_is_lost() -> TestResult {
    // Somebody is on the line.
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = puts_through().await?;
    let (gateway, address) = answering(&system, &oneuptime, None).await?;
    system.call(address, "caller@example.com").await?;
    system.hears(1, "INVITE").await?;
    system.next(2, "BYE", FromGateway, Fate::Lost);
    timeout(Duration::from_secs(5), gateway.stop()).await?;
    assert!(!system.seen(ToGateway, "200 BYE").is_empty());

    // An alert was read to somebody just now.
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    system.next(2, "BYE", FromGateway, Fate::Lost);
    let gateway = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some("test-secret".to_string()),
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        default_sip: Some(system.endpoint()),
        ..GatewayServerConfig::default()
    });
    let url = format!("http://127.0.0.1:{}/call", gateway.start().await?);
    let page = json!({
        "to": "5001", "message": "Checkout is down", "sync": true,
        "frameIntervalMs": 1, "dtmfTimeoutMs": 10,
    });
    let (_, answer) = post_json(&url, &page, Some("test-secret")).await?;
    assert_eq!(answer["outcome"], "answered", "{answer}");
    gateway.finish(Duration::from_secs(20)).await;
    assert!(!system.seen(ToGateway, "200 BYE").is_empty());
    Ok(())
}
