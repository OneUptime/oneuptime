//! Over UDP a message can be lost, come twice or come late. Whatever becomes of one: the phone the
//! gateway calls rings, and both sides know when the call begins and ends (RFC 3261, 9, 13 and 17).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use ou_sip_gateway::client::{
    BridgeStatus, CallOutcome, SipBridgeLegInput, SipBridgeLegResult, SipCallInput, SipCallResult,
    SipClient,
};
use ou_sip_gateway::registrar::{SipRegistrar, SipRegistrarConfig};
use ou_sip_gateway::rtp::RtpSession;
use ou_sip_gateway::sip_message::{extract_tag_from_header, SipMessage};
use ou_sip_gateway::transport::SipTransportKind;
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::common::telephone_system::Way::{FromGateway, ToGateway};
use crate::common::telephone_system::{branch, Fate, Phone, TelephoneSystem, TIMERS};
use crate::common::{eventually, TestError, TestResult};

fn client(system: &TelephoneSystem) -> SipClient {
    let tts = TtsEngine::new(TtsEngineConfig {
        engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..TtsEngineConfig::default()
    });
    SipClient::new(system.endpoint(), Arc::new(tts))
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
async fn put_through(system: &TelephoneSystem, hangs_up: &CancellationToken) -> SipBridgeLegResult {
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
fn is_repeated(messages: &[SipMessage]) -> bool {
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
