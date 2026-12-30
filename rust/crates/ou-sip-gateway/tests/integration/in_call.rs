//! What the telephone system asks for inside a call: its sound goes to another phone, it is on
//! hold, or it is only asked whether the gateway is there (RFC 3261, 14; RFC 3264; RFC 3311). The
//! sound and the keys of a call are those of the phone the telephone system named.

use std::net::SocketAddr;

use ou_sip_gateway::client::{SipCallInput, SipCallResult};
use ou_sip_gateway::inbound::SipInboundServer;
use ou_sip_gateway::sdp::parse_sdp_answer;
use ou_sip_gateway::sip_message::{serialize_sip_request, SipMessage};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::GatewayError;
use tokio::task::JoinHandle;

use super::lossy_udp::{answering, calling_by, client, is_repeated, puts_through};
use crate::common::telephone_system::Way::{FromGateway, ToGateway};
use crate::common::telephone_system::{Fate, Phone, Telephone, TelephoneSystem};
use crate::common::{port_of, udp, HttpRecorder, TestError, TestResult};

/// Reads an alert to somebody until they press a key.
fn page(system: &TelephoneSystem) -> JoinHandle<Result<SipCallResult, GatewayError>> {
    let client = client(system);
    tokio::spawn(async move {
        let input = SipCallInput {
            to: "5001".to_string(),
            message: "Checkout is down".to_string(),
            repeat_count: Some(10_000.0),
            frame_interval_ms: Some(2.0),
            dtmf_timeout_ms: Some(10.0),
            ..SipCallInput::default()
        };
        client.place_call(input).await
    })
}

pub(super) const CALLER: &str = "caller@example.com";

/// A caller who was put through to somebody.
pub(super) struct Conversation {
    pub(super) system: TelephoneSystem,
    /// The telephone of the caller. That of the other one is the system's.
    pub(super) caller: Telephone,
    /// The call of the other one.
    pub(super) responder: String,
    _gateway: SipInboundServer,
    _oneuptime: HttpRecorder,
}

impl Conversation {
    async fn start() -> Result<Self, TestError> {
        let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
        let endpoint = system.endpoint();
        Self::through(system, endpoint).await
    }

    /// One through a gateway that places its calls with `endpoint`, which is `system`.
    pub(super) async fn through(
        system: TelephoneSystem,
        endpoint: SipEndpointConfig,
    ) -> Result<Self, TestError> {
        let oneuptime = puts_through().await?;
        let (gateway, address) = calling_by(endpoint, &oneuptime, None).await?;
        let caller = Telephone::new().await?;
        let sound = caller.describes("sendrecv");
        system.call_with(address, CALLER, Some(&sound)).await?;
        let invite = system.hears(1, "INVITE").await?.remove(0);
        let responder = invite.header("call-id").unwrap_or_default().to_string();
        let conversation = Self {
            system,
            caller,
            responder,
            _gateway: gateway,
            _oneuptime: oneuptime,
        };
        let responder = conversation.system.telephone();
        conversation
            .is_between(&conversation.caller, responder, 1)
            .await?;
        Ok(conversation)
    }

    /// Fails unless the two hear each other: the caller say `sound`, and the other one the next.
    async fn is_between(&self, caller: &Telephone, responder: &Telephone, sound: u8) -> TestResult {
        let of_the_caller = self.system.gateway_hears_at(Some(CALLER))?;
        let of_the_responder = self.system.gateway_hears_at(Some(&self.responder))?;
        let both = caller.is_heard_by(responder, sound, &of_the_caller).await?
            && responder
                .is_heard_by(caller, sound + 1, &of_the_responder)
                .await?;
        both.then_some(())
            .ok_or_else(|| format!("they do not hear each other: {:?}", self.system.all()).into())
    }
}

/// Fails unless `answer` takes a request and has the gateway hear at `address`.
fn is_taken(answer: &SipMessage, address: &str) -> TestResult {
    assert_eq!(answer.code(), 200, "{answer:?}");
    let sound = parse_sdp_answer(&answer.body)?;
    assert_eq!(
        format!("{}:{}", sound.remote_ip, sound.remote_rtp_port),
        address
    );
    assert!(answer.header("contact").is_some());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_goes_on_at_the_phone_its_call_is_moved_to() -> TestResult {
    for system in [
        TelephoneSystem::over_udp(Phone::PicksUp).await?,
        TelephoneSystem::over_tcp(Phone::PicksUp).await?,
    ] {
        let page = page(&system);
        assert!(system.telephone().hears().await);
        let gateway = system.gateway_hears_at(None)?;

        let other = Telephone::new().await?;
        let sound = other.describes("sendrecv");
        let moved = system.asks("INVITE", None, Some(&sound)).await?;
        is_taken(&moved, &gateway)?;
        assert!(other.hears().await);
        assert!(system.telephone().hears_nothing().await);

        other.says(0xff, &gateway).await?;
        system.telephone().presses("2", &gateway).await?;
        other.presses("1", &gateway).await?;
        assert_eq!(page.await??.dtmf_digit.as_deref(), Some("1"));
        // The call that has ended is not moved any more. Over TCP its connection is closed.
        if system.endpoint().transport == SipTransportKind::Udp {
            let late = system.asks("INVITE", None, Some(&sound)).await?;
            assert_eq!(late.code(), 481);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conversation_goes_on_at_the_phones_its_calls_are_moved_to() -> TestResult {
    let talk = Conversation::start().await?;
    let (caller, responder) = (Telephone::new().await?, Telephone::new().await?);
    for (call, telephone) in [(CALLER, &caller), (&talk.responder, &responder)] {
        let gateway = talk.system.gateway_hears_at(Some(call))?;
        let sound = telephone.describes("sendrecv");
        let moved = talk.system.asks("INVITE", Some(call), Some(&sound)).await?;
        is_taken(&moved, &gateway)?;
    }
    talk.is_between(&caller, &responder, 11).await?;

    // The phones they had before are not on the line any more.
    let gateway = talk.system.gateway_hears_at(Some(CALLER))?;
    talk.caller.says(21, &gateway).await?;
    assert!(talk.caller.hears_nothing().await);
    assert!(!responder.has_heard(21));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_on_hold_hears_nothing_until_it_is_taken_back() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let page = page(&system);
    let telephone = system.telephone();
    let talks = telephone.describes("sendrecv");
    for (hold, answered) in [
        (telephone.describes("sendonly"), "a=recvonly"),
        (telephone.describes("inactive"), "a=inactive"),
        (
            talks.replace("c=IN IP4 127.0.0.1", "c=IN IP4 0.0.0.0"),
            "a=recvonly",
        ),
    ] {
        assert!(telephone.hears().await);
        let held = system.asks("INVITE", None, Some(&hold)).await?;
        assert_eq!(held.code(), 200);
        assert!(held.body.contains(answered), "{}", held.body);
        assert!(telephone.hears_nothing().await);
        let back = system.asks("INVITE", None, Some(&talks)).await?;
        assert!(back.body.contains("a=sendrecv"), "{}", back.body);
    }
    assert!(telephone.hears().await);
    telephone
        .presses("1", &system.gateway_hears_at(None)?)
        .await?;
    assert_eq!(page.await??.dtmf_digit.as_deref(), Some("1"));

    // The caller puts somebody on hold, who is still there when they take the call back.
    let talk = Conversation::start().await?;
    let hold = talk.caller.describes("sendonly");
    let held = talk
        .system
        .asks("INVITE", Some(CALLER), Some(&hold))
        .await?;
    assert_eq!(held.code(), 200);
    let gateway = talk.system.gateway_hears_at(Some(&talk.responder))?;
    talk.system.telephone().says(31, &gateway).await?;
    assert!(talk.caller.hears_nothing().await);
    assert!(!talk.caller.has_heard(31));
    let back = talk.caller.describes("sendrecv");
    talk.system
        .asks("INVITE", Some(CALLER), Some(&back))
        .await?;
    let responder = talk.system.telephone();
    talk.is_between(&talk.caller, responder, 41).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_telephone_system_that_asks_for_the_sound_answers_it_in_its_confirmation() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let page = page(&system);
    assert!(system.telephone().hears().await);
    let gateway = system.gateway_hears_at(None)?;
    let other = Telephone::new().await?;
    let sound = other.describes("sendrecv");
    let described = system.asks_for_the_sound(None, &sound).await?;
    is_taken(&described, &gateway)?;
    assert!(
        described.body.contains("RTP/AVP 0 8 101"),
        "{}",
        described.body
    );
    assert!(other.hears().await);
    other.presses("1", &gateway).await?;
    assert_eq!(page.await??.dtmf_digit.as_deref(), Some("1"));

    let talk = Conversation::start().await?;
    let gateway = talk.system.gateway_hears_at(Some(CALLER))?;
    let described = talk.system.asks_for_the_sound(Some(CALLER), &sound).await?;
    is_taken(&described, &gateway)?;
    talk.is_between(&other, talk.system.telephone(), 11).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_asked_inside_a_call_is_answered() -> TestResult {
    let talk = Conversation::start().await?;
    let (system, responder) = (&talk.system, talk.responder.as_str());
    let (new_caller, new_responder) = (Telephone::new().await?, Telephone::new().await?);
    for (call, telephone) in [(CALLER, &new_caller), (responder, &new_responder)] {
        let ask = |method, body| system.asks(method, Some(call), body);
        let sound = telephone.describes("sendrecv");
        let updated = ask("UPDATE", Some(&sound)).await?;
        is_taken(&updated, &system.gateway_hears_at(Some(call))?)?;

        // Without a description it asks only whether the call is still there.
        let updated = ask("UPDATE", None).await?;
        assert_eq!((updated.code(), updated.body.as_str()), (200, ""));

        let options = ask("OPTIONS", None).await?;
        assert_eq!(options.code(), 200);
        let unknown = ask("INFO", None).await?;
        assert_eq!(unknown.code(), 405);
        for answer in [options, unknown] {
            assert_eq!(
                answer.header("allow"),
                Some("INVITE, ACK, BYE, CANCEL, OPTIONS, UPDATE")
            );
        }

        // A sound the gateway does not have is refused, and the call goes on as it was.
        let other = sound.replace("RTP/AVP", "RTP/SAVP");
        assert_eq!(ask("INVITE", Some(&other)).await?.code(), 488);
    }
    talk.is_between(&new_caller, &new_responder, 11).await
}

/// Sends the gateway an INVITE inside a call it does not have, and returns the answer.
async fn unknown_call(gateway: SocketAddr) -> Result<SipMessage, TestError> {
    let system = udp().await?;
    let port = port_of(&system)?;
    let invite = serialize_sip_request(
        "INVITE",
        &format!("sip:+14155550100@{gateway}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{port};branch=z9hG4bKunknown"),
            ),
            ("From", "<sip:+19998887777@pbx.example.com>;tag=caller"),
            ("To", "<sip:+14155550100@127.0.0.1>;tag=before-the-restart"),
            ("Call-ID", "unknown@example.com"),
            ("CSeq", "7 INVITE"),
            ("Content-Type", "application/sdp"),
        ],
        Some(&Telephone::new().await?.describes("sendrecv")),
    );
    system.send_to(&invite, gateway).await?;
    let limit = std::time::Duration::from_secs(5);
    let answer = crate::common::recv_from(&system, limit).await;
    let (bytes, _) = answer.ok_or("the gateway did not answer")?;
    Ok(ou_sip_gateway::sip_message::parse_sip_message(&bytes)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invite_inside_a_call_the_gateway_does_not_have_calls_nobody() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let oneuptime = puts_through().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    let answer = unknown_call(address).await?;
    assert_eq!(answer.code(), 481);
    assert_eq!(
        answer.header("to"),
        Some("<sip:+14155550100@127.0.0.1>;tag=before-the-restart")
    );

    // Nor does one in a call that is over.
    system.call(address, CALLER).await?;
    system.hears(1, "INVITE").await?;
    assert!(system.caller_hangs_up(CALLER).await);
    let (asked, called) = (
        oneuptime.recorded().len(),
        system.seen(FromGateway, "INVITE").len(),
    );
    let sound = system.telephone().describes("sendrecv");
    let late = system.asks("INVITE", Some(CALLER), Some(&sound)).await?;
    assert_eq!(late.code(), 481);
    assert!(system.telephone().hears_nothing().await);
    assert_eq!(system.seen(FromGateway, "INVITE").len(), called);
    assert!(oneuptime.recorded().iter().skip(asked).all(|call| {
        // Only the end of the call that was going on.
        call.json["callerHungUp"] == true
    }));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_is_moved_also_when_the_answer_is_lost() -> TestResult {
    let talk = Conversation::start().await?;
    let (caller, responder) = (Telephone::new().await?, Telephone::new().await?);
    for (call, telephone) in [(CALLER, &caller), (&talk.responder, &responder)] {
        let system = &talk.system;
        let before = system.seen(FromGateway, "200 INVITE").len();
        system.next(1, "INVITE", ToGateway, Fate::Lost);
        system.next(2, "200 INVITE", FromGateway, Fate::Lost);
        let sound = telephone.describes("sendrecv");
        let moved = system.asks("INVITE", Some(call), Some(&sound)).await?;
        is_taken(&moved, &system.gateway_hears_at(Some(call))?)?;
        let answers = system.seen(FromGateway, "200 INVITE").split_off(before);
        assert!(
            answers.len() >= 3 && is_repeated(&answers),
            "{:?}",
            system.all()
        );
    }
    talk.is_between(&caller, &responder, 11).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_and_a_voice_count_from_the_phone_that_is_in_the_call() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let page = page(&system);
    assert!(system.telephone().hears().await);
    let gateway = system.gateway_hears_at(None)?;
    let other = Telephone::new().await?;
    system.speak().await?;
    other.presses("2", &gateway).await?;
    system.telephone().presses("1", &gateway).await?;
    assert_eq!(page.await??.dtmf_digit.as_deref(), Some("1"));

    let talk = Conversation::start().await?;
    for call in [CALLER, &talk.responder] {
        let gateway = talk.system.gateway_hears_at(Some(call))?;
        other.says(99, &gateway).await?;
    }
    let responder = talk.system.telephone();
    talk.is_between(&talk.caller, responder, 11).await?;
    assert!(!talk.caller.has_heard(99) && !responder.has_heard(99));
    Ok(())
}

/// An address translation gives the phone another address than the one it names.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_behind_an_address_translation_is_heard_and_nobody_else_is() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let page = page(&system);
    assert!(system.telephone().hears().await);
    let gateway = system.gateway_hears_at(None)?;
    let (translated, other) = (Telephone::new().await?, Telephone::new().await?);
    translated.says(0xff, &gateway).await?;
    other.presses("2", &gateway).await?;
    translated.presses("1", &gateway).await?;
    assert_eq!(page.await??.dtmf_digit.as_deref(), Some("1"));
    Ok(())
}
