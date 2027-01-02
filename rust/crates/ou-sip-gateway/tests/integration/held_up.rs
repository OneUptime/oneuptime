//! A telephone system that says what is no SIP, that confirms nothing or that does not read what it
//! is answered holds nobody up: the gateway answers the others, and stops when it is told to.

use std::net::SocketAddr;
use std::time::Duration;

use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::sip_message::{
    extract_sip_stream_messages, parse_sip_message, serialize_sip_request, SipMessage,
};
use ou_sip_gateway::transport::SipEndpointConfig;
use ou_sip_gateway::SipTimers;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream, UdpSocket};
use tokio::time::timeout;

use super::lossy_udp::voice;
use crate::common::telephone_system::TIMERS;
use crate::common::{recv_from, udp, TestError, TestResult};

/// How soon the gateway answers what it is free for.
const SOON: Duration = Duration::from_secs(5);

/// A gateway for the telephone systems of this machine, and where it listens over UDP and TCP.
async fn gateway(
    timers: SipTimers,
) -> Result<(SipInboundServer, SocketAddr, SocketAddr), TestError> {
    let gateway = SipInboundServer::new(SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: 0,
        transport: SipInboundTransportMode::Both,
        local_ip: Some("127.0.0.1".to_string()),
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: "http://127.0.0.1:1/voice".to_string(),
        gateway_secret: None,
        outbound_sip: Some(SipEndpointConfig {
            timers,
            ..SipEndpointConfig::default()
        }),
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: None,
        frame_interval_ms: None,
        tts: voice(),
    });
    let (over_udp, over_tcp) = gateway.start().await?;
    let at = |port| SocketAddr::from(([127, 0, 0, 1], port));
    Ok((gateway, at(over_udp), at(over_tcp)))
}

/// The request `method` of the call `call_id`. An INVITE offers no sound, which is refused.
fn request(method: &str, call_id: &str) -> Vec<u8> {
    serialize_sip_request(
        method,
        "sip:oncall@127.0.0.1",
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1;rport;branch=z9hG4bK{call_id}"),
            ),
            ("From", "<sip:caller@pbx.example>;tag=caller"),
            ("To", "<sip:oncall@127.0.0.1>"),
            ("Call-ID", call_id),
            ("CSeq", &format!("1 {method}")),
        ],
        (method == "INVITE").then_some("v=0\r\n"),
    )
}

/// What `connection` brings until `is_it` takes a message, which is returned.
async fn hears(
    connection: &mut TcpStream,
    is_it: impl Fn(&SipMessage) -> bool,
) -> Result<SipMessage, TestError> {
    let (mut came, mut chunk) = (Vec::new(), [0_u8; 8192]);
    loop {
        let len = timeout(SOON, connection.read(&mut chunk)).await??;
        if len == 0 {
            return Err("the gateway closed the connection".into());
        }
        came.extend_from_slice(&chunk[..len]);
        let (messages, rest) = extract_sip_stream_messages(&came);
        came = rest;
        if let Some(message) = messages.into_iter().find(&is_it) {
            return Ok(message);
        }
    }
}

/// Whether the gateway says over UDP that it is there.
async fn answers(gateway: SocketAddr, call_id: &str) -> Result<bool, TestError> {
    let system: &UdpSocket = &*udp().await?;
    system
        .send_to(&request("OPTIONS", call_id), gateway)
        .await?;
    let Some((answer, _)) = recv_from(system, SOON).await else {
        return Ok(false);
    };
    Ok(parse_sip_message(&answer)?.code() == 200)
}

fn is_answer_to(message: &SipMessage, call_id: &str) -> bool {
    message.is_response && message.header("call-id") == Some(call_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_no_sip_ends_neither_the_listener_nor_a_connection() -> TestResult {
    let (gateway, over_udp, over_tcp) = gateway(TIMERS).await?;
    let no_sip: [&[u8]; 5] = [
        b"\0\xff\xfe\r\n\r\n",
        b"HELLO\r\n\r\n",
        b"SIP/2.0 \xe2\x82\xac00 OK\r\nl: 0\r\n\r\n",
        b"INVITE sip:a@b SIP/3.0\r\nVia\r\n: \r\n\r\n",
        b"OPTIONS sip:a@b SIP/2.0\r\nVia: \xc3\r\nCSeq: \xc3\r\nl:\r\n\r\n",
    ];
    let system = udp().await?;
    let mut connection = TcpStream::connect(over_tcp).await?;
    for (number, message) in no_sip.into_iter().enumerate() {
        system.send_to(message, over_udp).await?;
        let id = format!("udp-{number}");
        assert!(answers(over_udp, &id).await?, "{id}");

        let id = format!("tcp-{number}");
        connection.write_all(message).await?;
        connection.write_all(&request("OPTIONS", &id)).await?;
        let answer = hears(&mut connection, |message| is_answer_to(message, &id)).await?;
        assert_eq!(answer.code(), 200, "{id}");
    }
    gateway.stop().await;
    Ok(())
}

/// Each refusal waits for its confirmation, up to half a minute.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_calls_that_nobody_confirms_leave_room_for_others() -> TestResult {
    const CALLS: usize = 100;
    let (gateway, over_udp, over_tcp) = gateway(SipTimers::default()).await?;

    let system = udp().await?;
    for number in 0..CALLS {
        let call = request("INVITE", &format!("refused-{number}"));
        system.send_to(&call, over_udp).await?;
        loop {
            let (answer, _) = recv_from(&system, SOON).await.ok_or("no answer")?;
            let answer = parse_sip_message(&answer)?;
            if is_answer_to(&answer, &format!("refused-{number}")) && answer.code() == 488 {
                break;
            }
        }
    }
    assert!(answers(over_udp, "others-over-udp").await?);

    let mut connection = TcpStream::connect(over_tcp).await?;
    for number in 0..CALLS {
        let call = request("INVITE", &format!("refused-tcp-{number}"));
        connection.write_all(&call).await?;
    }
    let other = request("OPTIONS", "others-over-tcp");
    connection.write_all(&other).await?;
    let is_it = |message: &SipMessage| is_answer_to(message, "others-over-tcp");
    assert_eq!(hears(&mut connection, is_it).await?.code(), 200);
    gateway.stop().await;
    Ok(())
}

/// A connection that takes in little of what it does not read.
async fn that_does_not_read(gateway: SocketAddr) -> Result<TcpStream, TestError> {
    let socket = TcpSocket::new_v4()?;
    socket.set_recv_buffer_size(4096)?;
    Ok(socket.connect(gateway).await?)
}

/// What the gateway has to say to it would pile up, and so would what it asks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_telephone_system_that_reads_nothing_is_not_heard_for_ever() -> TestResult {
    /// More than what the two ends of a connection take in unread.
    const TOO_MUCH: usize = 64 * 1024 * 1024;
    let (gateway, over_udp, over_tcp) = gateway(TIMERS).await?;
    let mut connection = that_does_not_read(over_tcp).await?;
    let asked = request("OPTIONS", "does-not-read").repeat(100);
    let mut heard = 0;
    let is_closed = timeout(Duration::from_secs(60), async {
        while heard < TOO_MUCH {
            if connection.write_all(&asked).await.is_err() {
                return true;
            }
            heard += asked.len();
        }
        false
    });
    assert_eq!(is_closed.await, Ok(true), "the gateway took {heard} bytes");

    assert!(answers(over_udp, "others-over-udp").await?);
    let mut other = TcpStream::connect(over_tcp).await?;
    other.write_all(&request("OPTIONS", "others")).await?;
    let answer = hears(&mut other, |message| is_answer_to(message, "others")).await?;
    assert_eq!(answer.code(), 200);
    gateway.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_gateway_stops_also_while_a_telephone_system_reads_nothing() -> TestResult {
    let (gateway, _, over_tcp) = gateway(SipTimers::default()).await?;
    let mut connection = that_does_not_read(over_tcp).await?;
    let asked = request("OPTIONS", "does-not-read").repeat(20_000);
    // Until the gateway waits for it.
    let is_sent = timeout(Duration::from_secs(3), connection.write_all(&asked));
    let _ = is_sent.await;
    timeout(SOON, gateway.stop()).await?;
    Ok(())
}
