//! The way the messages of a call take: back by every station a request came by, and inside a call
//! to the address the other end names in its Contact, by way of the proxies that asked to stay
//! between the two (RFC 3261, 8.2.6.2, 12.1, 12.2.1.1 and 18.1.1).

use std::net::SocketAddr;
use std::time::Duration;

use ou_sip_gateway::client::{CallOutcome, SipCallInput, SipCallResult, SipClient};
use ou_sip_gateway::sip_message::{parse_sip_message, serialize_sip_request, SipMessage};
use ou_sip_gateway::transport::SipEndpointConfig;
use ou_sip_gateway::GatewayError;
use serde_json::json;
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use super::lossy_udp::{answering, calling_by, puts_through, voice};
use crate::common::proxy::Proxy;
use crate::common::telephone_system::Way::FromGateway;
use crate::common::telephone_system::{Phone, Telephone, TelephoneSystem};
use crate::common::{eventually, recv_from, udp, HttpRecorder, TestError, TestResult};

const CALLER: &str = "caller@example.com";

/// Two proxies. The first brings the calls for a number to the second, and that one to `to`.
async fn two_proxies(to: SocketAddr) -> Result<[Proxy; 2], TestError> {
    let second = Proxy::to(to).await?;
    Ok([Proxy::to(second.address).await?, second])
}

/// How the gateway calls the phones of `system` by way of `proxies`.
fn by_way_of(proxies: &[Proxy; 2], system: &TelephoneSystem) -> SipEndpointConfig {
    SipEndpointConfig {
        pbx_port: f64::from(proxies[0].address.port()),
        ..system.endpoint()
    }
}

/// Reads an alert to somebody again and again, or once.
fn page(
    endpoint: SipEndpointConfig,
    times: f64,
) -> JoinHandle<Result<SipCallResult, GatewayError>> {
    let client = SipClient::new(endpoint, voice());
    tokio::spawn(async move {
        let input = SipCallInput {
            to: "5001".to_string(),
            message: "Checkout is down".to_string(),
            repeat_count: Some(times),
            frame_interval_ms: Some(1.0),
            dtmf_timeout_ms: Some(10.0),
            ..SipCallInput::default()
        };
        client.place_call(input).await
    })
}

/// The next message of the gateway that comes to `socket`.
async fn next(socket: &UdpSocket) -> Result<SipMessage, TestError> {
    let (bytes, _) = recv_from(socket, Duration::from_secs(5))
        .await
        .ok_or("the gateway sent nothing")?;
    Ok(parse_sip_message(&bytes)?)
}

fn call_id(message: &SipMessage) -> &str {
    message.header("call-id").unwrap_or_default()
}

/// Waits until the gateway hangs up in the call `of`.
async fn is_hung_up_on(system: &TelephoneSystem, of: &str) -> bool {
    let is_there = || {
        let byes = system.seen(FromGateway, "BYE");
        byes.iter().any(|bye| call_id(bye) == of)
    };
    eventually(Duration::from_secs(5), is_there).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_names_every_station_its_request_came_by() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::Rings).await?;
    let oneuptime = puts_through().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    let (caller, sound) = (udp().await?, Telephone::new().await?);
    let own = caller.local_addr()?;
    let others = [
        "SIP/2.0/UDP 192.0.2.2:5060;branch=z9hG4bKsecond",
        "SIP/2.0/TCP 192.0.2.3;branch=z9hG4bKthird, SIP/2.0/UDP 192.0.2.4;branch=z9hG4bKfourth",
    ];
    let proxies = [
        "<sip:192.0.2.1;lr>, <sip:192.0.2.2;lr>",
        "<sip:192.0.2.3;lr>",
    ];

    for (method, number, to) in [
        ("OPTIONS", 1, "<sip:oncall@pbx.example.com>"),
        ("INVITE", 2, "<sip:oncall@pbx.example.com>"),
        ("BYE", 3, "<sip:oncall@pbx.example.com>;tag=x"),
    ] {
        // The first station is behind an address translation, and asks for its port.
        let first = format!("SIP/2.0/UDP 192.0.2.1:5060;rport;branch=z9hG4bKfirst{number}");
        let request = serialize_sip_request(
            method,
            "sip:oncall@pbx.example.com",
            &[
                ("Via", &first),
                ("Via", others[0]),
                ("v", others[1]),
                ("Record-Route", proxies[0]),
                ("Record-Route", proxies[1]),
                ("From", "<sip:+19998887777@pbx.example.com>;tag=1"),
                ("To", to),
                ("Call-ID", CALLER),
                ("CSeq", &format!("{number} {method}")),
                ("Contact", &format!("<sip:caller@{own}>")),
            ],
            Some(&sound.describes("sendrecv")),
        );
        caller.send_to(&request, address).await?;
        let noted = format!(
            "SIP/2.0/UDP 192.0.2.1:5060;rport={};branch=z9hG4bKfirst{number};received=127.0.0.1",
            own.port()
        );
        loop {
            let answer = next(&caller).await?;
            let stations = [noted.as_str(), others[0], others[1]];
            assert_eq!(answer.header_values("via"), stations, "{answer:?}");
            let takes = [180, 200].contains(&answer.code());
            let stay: &[&str] = if takes { &proxies } else { &[] };
            assert_eq!(answer.header_values("record-route"), stay, "{answer:?}");
            if answer.code() == 200 {
                break;
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_and_its_hang_up_go_by_way_of_two_proxies() -> TestResult {
    for phone_hangs_up in [false, true] {
        let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
        let proxies = two_proxies(system.address()).await?;
        let times = if phone_hangs_up { 10_000.0 } else { 1.0 };
        let page = page(by_way_of(&proxies, &system), times);
        if phone_hangs_up {
            assert!(system.telephone().hears().await);
            assert!(system.hang_up().await);
        }
        let page = page.await??;
        assert_eq!(page.outcome, CallOutcome::Answered, "{page:?}");
        assert!(system.telephone().has_heard_something());

        let phone = format!("sip:phone@{}", system.address());
        let routes = [&proxies[0], &proxies[1]].map(|proxy| format!("<sip:{};lr>", proxy.address));
        let sent: &[&str] = if phone_hangs_up {
            &["ACK"]
        } else {
            &["ACK", "BYE"]
        };
        for method in sent {
            let there = system.hears(1, method).await?.remove(0);
            assert_eq!(there.request_uri.as_deref(), Some(phone.as_str()));
            assert_eq!(there.header_values("via").len(), 3);
            assert_eq!(there.header("route"), None);
            let sent = proxies[0].first(method).ok_or("it went another way")?;
            assert_eq!(sent.request_uri.as_deref(), Some(phone.as_str()));
            assert_eq!(sent.header_values("route"), routes);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_and_somebody_on_call_talk_by_way_of_proxies() -> TestResult {
    for caller_hangs_up in [false, true] {
        let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
        let to_phones = two_proxies(system.address()).await?;
        let oneuptime = puts_through().await?;
        let endpoint = by_way_of(&to_phones, &system);
        let (_gateway, address) = calling_by(endpoint, &oneuptime, None).await?;
        let to_gateway = two_proxies(address).await?;

        let caller = Telephone::new().await?;
        let sound = caller.describes("sendrecv");
        let first = to_gateway[0].address;
        system.call_with(first, CALLER, Some(&sound)).await?;
        let invite = system.hears(1, "INVITE").await?.remove(0);
        let responder = system.telephone();
        let hears = system.gateway_hears_at(Some(CALLER))?;
        assert!(caller.is_heard_by(responder, 1, &hears).await?);
        let hears = system.gateway_hears_at(Some(call_id(&invite)))?;
        assert!(responder.is_heard_by(&caller, 2, &hears).await?);

        // Whoever hangs up, the other one is told.
        let (one, other) = if caller_hangs_up {
            (CALLER, call_id(&invite))
        } else {
            (call_id(&invite), CALLER)
        };
        assert!(system.caller_hangs_up(one).await, "{:?}", system.all());
        assert!(is_hung_up_on(&system, other).await, "{:?}", system.all());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_gateway_asks_for_goes_to_the_contact_of_the_other_end() -> TestResult {
    let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
    let phone = udp().await?;
    let contact = phone.local_addr()?;
    system.names(contact);
    let paged = page(system.endpoint(), 1.0);
    let ack = next(&phone).await?;
    assert_eq!(ack.method.as_deref(), Some("ACK"));
    // It says nothing there, so the telephone system is asked as well.
    system.hears(1, "ACK").await?;
    let bye = loop {
        let message = next(&phone).await?;
        if message.method.as_deref() == Some("BYE") {
            break message;
        }
    };
    system.hears(1, "BYE").await?;
    for request in [ack, bye] {
        let uri = format!("sip:phone@{contact}");
        assert_eq!(request.request_uri, Some(uri));
    }
    assert_eq!(paged.await??.outcome, CallOutcome::Answered);

    // The same for a caller.
    let oneuptime = HttpRecorder::start().await?;
    oneuptime.respond_with(|_, _| json!([{"action": "hangup"}]).to_string());
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    system.call(address, CALLER).await?;
    loop {
        // What came again in the call before may still be there.
        let message = next(&phone).await?;
        if (message.method.as_deref(), call_id(&message)) == (Some("BYE"), CALLER) {
            break;
        }
    }
    assert!(is_hung_up_on(&system, CALLER).await);
    Ok(())
}

/// Where OneUptime is told how it went with somebody who was called.
const NEXT_STEP: &str = "/next-step";

/// OneUptime, which wants to know how it went with the one it has a caller put through to.
async fn asks_how_it_went() -> Result<HttpRecorder, TestError> {
    let oneuptime = HttpRecorder::start().await?;
    let url = format!("{}{NEXT_STEP}", oneuptime.base_url);
    oneuptime.respond_with(move |path, _| {
        if path == NEXT_STEP {
            return json!([{"action": "hangup"}]).to_string();
        }
        let calls =
            json!({"action": "dial", "to": "5001", "timeoutSeconds": 20, "statusCallbackUrl": url});
        json!([calls]).to_string()
    });
    Ok(oneuptime)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_responder_who_hangs_up_is_heard_over_tcp_and_tls() -> TestResult {
    let callers = TelephoneSystem::over_udp(Phone::Rings).await?;
    // By the connection of the call, and over TCP by one of its own as well.
    let over_a_new_one = TelephoneSystem::over_tcp(Phone::PicksUp).await?;
    over_a_new_one.opens_connections();
    for responders in [
        TelephoneSystem::over_tls(Phone::PicksUp).await?,
        TelephoneSystem::over_tcp(Phone::PicksUp).await?,
        over_a_new_one,
    ] {
        let oneuptime = asks_how_it_went().await?;
        let (gateway, _) = calling_by(responders.endpoint(), &oneuptime, None).await?;
        let address = SocketAddr::from(([127, 0, 0, 1], gateway.udp_port()));
        let caller = responders.endpoint().transport.param();
        callers.call(address, caller).await?;
        let hears = responders.hears(1, "ACK").await;
        assert!(hears.is_ok(), "{caller}: {hears:?}");

        assert!(responders.hang_up().await, "{caller}");
        let told = oneuptime.wait_for(NEXT_STEP, Duration::from_secs(1)).await;
        let told = told.ok_or("the caller is still on a silent line")?;
        assert_eq!(told.json["status"], "completed", "{caller}");
        assert!(is_hung_up_on(&callers, caller).await, "{caller}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_who_hangs_up_over_a_new_connection_is_heard() -> TestResult {
    let system = TelephoneSystem::over_tcp(Phone::PicksUp).await?;
    system.opens_connections();
    let oneuptime = puts_through().await?;
    let (_gateway, address) = answering(&system, &oneuptime, None).await?;
    system.call(address, CALLER).await?;
    let invite = system.hears(1, "INVITE").await?.remove(0);
    system.hears(1, "ACK").await?;
    assert!(system.caller_hangs_up(CALLER).await);
    assert!(is_hung_up_on(&system, call_id(&invite)).await);
    Ok(())
}
