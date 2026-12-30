//! The image's program as the image runs it: started with the variables the
//! chart and Compose set, it says what it listens on, answers the control
//! API and its own health check, registers the trunk, and on SIGTERM
//! deregisters it, lets the calls in progress come to their end and exits
//! cleanly.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use ou_sip_gateway::sip_message::{
    parse_sip_message, serialize_sip_request, serialize_sip_response, SipMessage,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BINARY: &str = env!("CARGO_BIN_EXE_oneuptime-sip-voice-gateway");

fn command_with_clean_env() -> Command {
    let mut command = Command::new(BINARY);
    command.env_clear();
    if let Some(profile_file) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile_file);
    }
    command
}

fn free_port() -> Result<u16, Box<dyn std::error::Error>> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn free_udp_and_tcp_port() -> Result<u16, Box<dyn std::error::Error>> {
    for _ in 0..50 {
        let tcp = TcpListener::bind("127.0.0.1:0")?;
        let port = tcp.local_addr()?.port();
        if UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    Err("no port free for both UDP and TCP".into())
}

/// The program, its stdout read line by line.
struct Gateway {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Gateway {
    fn start(env: &[(&str, String)]) -> Result<Self, Box<dyn std::error::Error>> {
        let mut command = command_with_clean_env();
        command
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command.spawn()?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        Ok(Self { child, lines })
    }

    fn line(&self) -> Result<String, Box<dyn std::error::Error>> {
        Ok(self.lines.recv_timeout(Duration::from_secs(20))?)
    }

    fn terminate(&mut self) -> Result<ExitStatus, Box<dyn std::error::Error>> {
        self.send_sigterm()?;
        self.exits()
    }

    fn send_sigterm(&self) -> TestResult {
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()?;
        assert!(status.success());
        Ok(())
    }

    fn exits(&mut self) -> Result<ExitStatus, Box<dyn std::error::Error>> {
        for _ in 0..200 {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.child.kill()?;
        Err("the gateway did not stop on SIGTERM".into())
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn get(port: u16, path: &str) -> Result<(u16, serde_json::Value), Box<dyn std::error::Error>> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let status = answer
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or("no status")?;
    let body = answer
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or_default();
    Ok((status, serde_json::from_str(body)?))
}

fn healthcheck(port: u16) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(command_with_clean_env()
        .arg("healthcheck")
        .env("PORT", port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}

/// Asked for its help or its version it answers, and starts no gateway (#22168): one that did
/// would refuse the port.
#[test]
fn help_and_version_are_answers() -> TestResult {
    for (asked, said) in [
        ("--help", "Usage: oneuptime-sip-voice-gateway [COMMAND]"),
        (
            "--version",
            concat!(
                "oneuptime-sip-voice-gateway ",
                env!("CARGO_PKG_VERSION"),
                "\n"
            ),
        ),
    ] {
        let answer = command_with_clean_env()
            .arg(asked)
            .env("PORT", "3500.5")
            .output()?;
        assert_eq!(answer.status.code(), Some(0), "{asked}: {answer:?}");
        assert!(answer.stderr.is_empty(), "{asked}: {answer:?}");
        let printed = String::from_utf8(answer.stdout)?;
        assert!(printed.contains(said), "{asked} says {printed}");
    }
    Ok(())
}

/// An installation on which no certificate is checked is told so at each start (#17957).
#[test]
fn it_says_that_it_checks_no_certificate() -> TestResult {
    let stopped = command_with_clean_env()
        .envs([("PORT", "3500.5"), ("NODE_TLS_REJECT_UNAUTHORIZED", "0")])
        .output()?;
    let errors = String::from_utf8(stopped.stderr)?;
    let said = errors.matches(ou_http_kit::CHECKS_NOTHING).count();
    assert_eq!(said, 1, "{errors}");
    Ok(())
}

#[test]
fn starts_answers_its_health_check_registers_and_stops_on_sigterm() -> TestResult {
    // A PBX that registers the trunk: what it was sent, in order.
    let pbx = UdpSocket::bind("127.0.0.1:0")?;
    pbx.set_read_timeout(Some(Duration::from_secs(20)))?;
    let pbx_port = pbx.local_addr()?.port();
    let (registered, register_log) = mpsc::channel::<String>();
    let pbx_thread = std::thread::spawn(move || {
        let mut buf = vec![0_u8; 65_536];
        while let Ok((len, from)) = pbx.recv_from(&mut buf) {
            let Ok(msg) = parse_sip_message(&buf[..len]) else {
                continue;
            };
            if msg.method.as_deref() != Some("REGISTER") {
                continue;
            }
            let expires = msg.header("expires").unwrap_or_default().to_string();
            let contact = msg.header("contact").unwrap_or_default().to_string();
            let response = ou_sip_gateway::sip_message::serialize_sip_response(
                200,
                "OK",
                &[
                    ("Via", msg.header("via").unwrap_or_default()),
                    ("From", msg.header("from").unwrap_or_default()),
                    (
                        "To",
                        &format!("{};tag=pbx", msg.header("to").unwrap_or_default()),
                    ),
                    ("Call-ID", msg.header("call-id").unwrap_or_default()),
                    ("CSeq", msg.header("cseq").unwrap_or_default()),
                    ("Expires", &expires),
                ],
                None,
            );
            let _ = pbx.send_to(&response, from);
            if registered.send(format!("{expires} {contact}")).is_err() || expires == "0" {
                return;
            }
        }
    });

    let port = free_port()?;
    let sip_listen_port = free_udp_and_tcp_port()?;
    let mut gateway = Gateway::start(&[
        ("PORT", port.to_string()),
        ("BIND_HOST", "127.0.0.1".to_string()),
        ("GATEWAY_SECRET", "process-secret".to_string()),
        ("TTS_ENGINE", "synthetic".to_string()),
        ("SIP_PBX_HOST", "127.0.0.1".to_string()),
        ("SIP_PBX_PORT", pbx_port.to_string()),
        ("SIP_USERNAME", "trunk".to_string()),
        ("SIP_LOCAL_IP", "127.0.0.1".to_string()),
        ("SIP_SRTP_MODE", "optional".to_string()),
        ("SIP_REGISTER_ENABLED", "true".to_string()),
        ("SIP_REGISTER_EXPIRES", "120".to_string()),
        (
            "INCOMING_CALL_WEBHOOK_URL",
            "http://127.0.0.1:1/notification/incoming-call/voice".to_string(),
        ),
        ("SIP_LISTEN_PORT", sip_listen_port.to_string()),
    ])?;

    assert_eq!(
        gateway.line()?,
        format!(
            "OneUptime Inbound SIP UAS listening (UDP:{sip_listen_port}, TCP:{sip_listen_port})"
        )
    );
    assert_eq!(
        gateway.line()?,
        format!("OneUptime SIP REGISTER enabled for 127.0.0.1:{pbx_port} (expires=120s)")
    );
    assert_eq!(
        gateway.line()?,
        format!("OneUptime SIP Voice Gateway listening on port {port}")
    );

    let first = register_log.recv_timeout(Duration::from_secs(10))?;
    assert_eq!(
        first,
        format!("120 <sip:trunk@127.0.0.1:{sip_listen_port};transport=udp>")
    );

    let (status, health) = get(port, "/healthz")?;
    assert_eq!(status, 200);
    assert_eq!(health["ttsEngine"], "synthetic");
    assert_eq!(health["inboundSipEnabled"], true);
    assert_eq!(health["inboundSipPort"], sip_listen_port);
    assert_eq!(health["srtpMode"], "optional");
    assert_eq!(health["sipRegistration"]["state"], "registered");
    assert!(healthcheck(port)?);

    let status = gateway.terminate()?;
    assert!(status.success(), "{status:?}");
    let last = register_log.recv_timeout(Duration::from_secs(10))?;
    assert!(last.starts_with("0 "), "no deregistration: {last}");
    assert!(
        !healthcheck(port)?,
        "the health check passed with no gateway"
    );
    let _ = pbx_thread.join();
    Ok(())
}

#[test]
fn a_port_no_socket_takes_stops_it_at_start() -> TestResult {
    let output = command_with_clean_env().env("PORT", "3500.5").output()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("PORT"), "{stderr}");
    Ok(())
}

/// Sends `method`, the `time`th of its kind, for `call_id` from `caller` to the gateway that
/// listens on `gateway`.
fn send(
    caller: &UdpSocket,
    gateway: u16,
    (time, method): (u32, &str),
    call_id: &str,
) -> TestResult {
    let port = caller.local_addr()?.port();
    let request = serialize_sip_request(
        method,
        &format!("sip:+14155550100@127.0.0.1:{gateway}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{port};branch=z9hG4bK{call_id}{time}"),
            ),
            ("From", "<sip:+19998887777@pbx.example>;tag=caller"),
            ("To", "<sip:+14155550100@127.0.0.1>"),
            ("Call-ID", call_id),
            ("CSeq", &format!("{time} {method}")),
            ("Contact", &format!("<sip:+19998887777@127.0.0.1:{port}>")),
            ("Content-Type", "application/sdp"),
        ],
        Some("v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio 4000 RTP/AVP 0\r\n"),
    );
    caller.send_to(&request, ("127.0.0.1", gateway))?;
    Ok(())
}

/// The next message the gateway sends that is more than "it rings".
fn heard(caller: &UdpSocket) -> Result<SipMessage, Box<dyn std::error::Error>> {
    let mut buf = vec![0_u8; 65_536];
    loop {
        let (len, _) = caller.recv_from(&mut buf)?;
        let message = parse_sip_message(&buf[..len])?;
        if !message.is_response || message.code() >= 200 {
            return Ok(message);
        }
    }
}

#[test]
fn a_call_in_progress_is_not_cut_by_sigterm_and_no_new_one_is_taken() -> TestResult {
    // OneUptime, which says two seconds later what to do with the call.
    let oneuptime = TcpListener::bind("127.0.0.1:0")?;
    let webhook = format!("http://{}/voice", oneuptime.local_addr()?);
    std::thread::spawn(move || {
        for stream in oneuptime.incoming().map_while(Result::ok) {
            let mut stream = stream;
            // The whole request, and then two seconds without another word of it.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut request = [0_u8; 4096];
            while stream.read(&mut request).is_ok_and(|len| len > 0) {}
            let steps = r#"[{"action":"say","text":"Nobody is on call."},{"action":"hangup"}]"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{steps}",
                steps.len()
            );
        }
    });

    let sip_port = free_udp_and_tcp_port()?;
    let mut gateway = Gateway::start(&[
        ("PORT", free_port()?.to_string()),
        ("BIND_HOST", "127.0.0.1".to_string()),
        ("GATEWAY_SECRET", "process-secret".to_string()),
        ("TTS_ENGINE", "synthetic".to_string()),
        ("SIP_LOCAL_IP", "127.0.0.1".to_string()),
        ("SIP_LISTEN_PORT", sip_port.to_string()),
        ("INCOMING_CALL_WEBHOOK_URL", webhook),
    ])?;
    while !gateway
        .line()?
        .starts_with("OneUptime SIP Voice Gateway listening")
    {}

    let caller = UdpSocket::bind("127.0.0.1:0")?;
    caller.set_read_timeout(Some(Duration::from_secs(20)))?;
    send(&caller, sip_port, (1, "INVITE"), "in-progress")?;
    assert_eq!(heard(&caller)?.code(), 200);
    send(&caller, sip_port, (1, "ACK"), "in-progress")?;

    gateway.send_sigterm()?;
    assert_eq!(
        gateway.line()?,
        "OneUptime SIP Voice Gateway is stopping: it takes no new calls, and those in progress go on for up to 60 seconds"
    );
    // A PBX that asks whether the gateway takes calls hears that it does not.
    let too_late = UdpSocket::bind("127.0.0.1:0")?;
    too_late.set_read_timeout(Some(Duration::from_secs(20)))?;
    let mut asked = 0;
    loop {
        asked += 1;
        send(&too_late, sip_port, (asked, "OPTIONS"), "asks")?;
        if heard(&too_late)?.code() == 503 {
            break;
        }
        assert!(asked < 100, "the gateway still takes calls");
        std::thread::sleep(Duration::from_millis(10));
    }
    send(&too_late, sip_port, (1, "INVITE"), "too-late")?;
    assert_eq!(heard(&too_late)?.code(), 503);
    send(&too_late, sip_port, (1, "ACK"), "too-late")?;
    assert!(gateway.child.try_wait()?.is_none());

    let hung_up = heard(&caller)?;
    assert_eq!(hung_up.method.as_deref(), Some("BYE"));
    assert_eq!(hung_up.header("call-id"), Some("in-progress"));
    let copied = ["Via", "From", "To", "Call-ID", "CSeq"]
        .map(|name| (name, hung_up.header(name).unwrap_or_default()));
    let ok = serialize_sip_response(200, "OK", &copied, None);
    caller.send_to(&ok, ("127.0.0.1", sip_port))?;
    let status = gateway.exits()?;
    assert!(status.success(), "{status:?}");
    Ok(())
}

/// Nobody reads the log of a container while its node is too busy to keep it. Neither the health
/// check nor the end waits for that (#18362).
#[test]
fn it_answers_and_stops_while_nobody_reads_its_log() -> TestResult {
    let port = free_port()?;
    let mut gateway = command_with_clean_env();
    gateway
        .env("PORT", port.to_string())
        .env("BIND_HOST", "127.0.0.1")
        .env("GATEWAY_SECRET", "process-secret")
        .env("TTS_ENGINE", "synthetic");
    let ended = ou_runtime::testing::run_unread(gateway, port, "/healthz")?;
    assert!(ended.success(), "{ended}");
    Ok(())
}
