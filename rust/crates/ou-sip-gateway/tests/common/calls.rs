//! An incoming call from both ends: somebody who calls the on-call number, the phones of the
//! people on call, and a voice that writes down what the caller hears.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::UdpSocket;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{port_of, recv_from, reply, udp, Shared, TestError, TestResult};
use ou_sip_gateway::inbound::{extract_sip_user, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::rtp::{encode_rfc4733_event_packet, Rfc4733Event};
use ou_sip_gateway::sdp::{build_sdp_offer, parse_sdp_answer, SdpOfferInput};
use ou_sip_gateway::sip_message::{parse_sip_message, serialize_sip_request, SipMessage};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use ou_sip_gateway::GatewayError;

pub const SECRET: &str = "calls-hmac-secret";
/// The number the team gives out.
pub const ON_CALL_NUMBER: &str = "+14155550100";
/// Whose phone is busy.
pub const BUSY: &str = "+15550001001";
/// Who picks up.
pub const ANSWERS: &str = "+15550001002";

/// The steps that say `words` and ring `person`.
pub fn ring(words: &str, language: &str, person: &str, status_url: &str) -> Value {
    json!([
        {"action": "say", "text": words, "language": language},
        {"action": "dial", "to": person, "from": ON_CALL_NUMBER, "timeoutSeconds": 5,
         "statusCallbackUrl": status_url},
    ])
}

/// The gateway's settings for calls OneUptime is asked about at `webhook`.
pub fn inbound_config(webhook: String, people: &People, voice: &Voice) -> SipInboundServerConfig {
    SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: 0,
        transport: SipInboundTransportMode::Udp,
        local_ip: Some("127.0.0.1".to_string()),
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: webhook,
        gateway_secret: Some(SECRET.to_string()),
        outbound_sip: Some(SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(people.port),
            transport: SipTransportKind::Udp,
            from_number: Some(ON_CALL_NUMBER.to_string()),
            ..SipEndpointConfig::default()
        }),
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: None,
        frame_interval_ms: Some(5.0),
        tts: Arc::clone(&voice.tts),
    }
}

/// A port nobody listens on.
pub async fn closed_port() -> Result<u16, TestError> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    Ok(listener.local_addr()?.port())
}

/// A voice that writes down what it says.
pub struct Voice {
    pub tts: Arc<TtsEngine>,
    said: PathBuf,
    _files: TempDir,
}

impl Voice {
    /// One of `language` (`de_DE`), as the name of its model says.
    pub fn new(language: &str) -> Result<Self, TestError> {
        let files = tempfile::tempdir()?;
        let path = |name: &str| files.path().join(name);
        std::fs::write(path(&format!("{language}-test.onnx")), "a model")?;
        std::fs::write(path(&format!("{language}-test.onnx.json")), "{}")?;
        std::fs::write(path("words.wav"), a_tenth_of_a_second())?;
        // eSpeak NG's arguments: -v LANGUAGE -s 150 -w FILE -- WORDS
        let (espeak, said) = (path("espeak-ng"), path("said"));
        std::fs::write(
            &espeak,
            format!(
                "#!/bin/sh\nprintf '%s: %s\\n' \"$2\" \"$8\" >> '{}'\ncp '{}' \"$6\"\n",
                said.display(),
                path("words.wav").display()
            ),
        )?;
        std::fs::set_permissions(&espeak, std::fs::Permissions::from_mode(0o755))?;
        Ok(Self {
            tts: Arc::new(TtsEngine::new(TtsEngineConfig {
                engine_preference: TtsPreference::Only(TtsBackendKind::EspeakNg),
                piper_binary: None,
                piper_voices_dir: Some(files.path().to_string_lossy().into_owned()),
                espeak_binary: Some(espeak.to_string_lossy().into_owned()),
            })),
            said,
            _files: files,
        })
    }

    /// Each sentence said so far, after its language: `de: Hallo.`
    pub fn said(&self) -> Vec<String> {
        std::fs::read_to_string(&self.said)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

/// A WAV of 8 kHz mono samples.
pub fn a_tenth_of_a_second() -> Vec<u8> {
    let samples = [0_u8; 1600];
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + 1600_u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    // PCM, one channel.
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&8000_u32.to_le_bytes());
    wav.extend_from_slice(&16_000_u32.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&1600_u32.to_le_bytes());
    wav.extend_from_slice(&samples);
    wav
}

/// The phones of the people on call: every one is busy, but [`ANSWERS`]'s.
pub struct People {
    pub port: u16,
    /// Whose phone was rung, in order.
    pub rung: Arc<Shared<Vec<String>>>,
    /// Lets the person who picked up hang up.
    pub hang_up: Arc<Notify>,
    /// Lets the person who picked up press 1.
    pub press: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Drop for People {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl People {
    pub async fn on_call() -> Result<Self, TestError> {
        let (sip, rtp) = (udp().await?, udp().await?);
        let (port, rtp_port) = (port_of(&sip)?, port_of(&rtp)?);
        let rung = Shared::new(Vec::new());
        let (hang_up, press) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (heard, hangs_up) = (Arc::clone(&rung), Arc::clone(&hang_up));
        let presses = Arc::clone(&press);
        let task = tokio::spawn(async move {
            while let Some((buf, from)) = recv_from(&sip, Duration::from_secs(120)).await {
                let Ok(msg) = parse_sip_message(&buf) else {
                    continue;
                };
                if matches!(msg.method.as_deref(), Some("BYE" | "CANCEL")) {
                    let to = msg.header("to").unwrap_or_default();
                    let _ = sip
                        .send_to(&reply(&msg, 200, "OK", to, &[], None), from)
                        .await;
                }
                if msg.method.as_deref() != Some("INVITE") {
                    continue;
                }
                let person = extract_sip_user(msg.request_uri.as_deref().unwrap_or_default());
                heard.update(|rung| rung.push(person.clone()));
                let to = msg.header("to").unwrap_or_default().to_string();
                if person != ANSWERS {
                    let busy = reply(&msg, 486, "Busy Here", &format!("{to};tag=busy"), &[], None);
                    let _ = sip.send_to(&busy, from).await;
                    continue;
                }
                let sdp = format!(
                    "v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio {rtp_port} RTP/AVP 0 101\r\na=rtpmap:101 telephone-event/8000\r\n"
                );
                let tagged = format!("{to};tag=answers");
                let kind = [("Content-Type", "application/sdp")];
                let answer = reply(&msg, 200, "OK", &tagged, &kind, Some(&sdp));
                let _ = sip.send_to(&answer, from).await;
                if let Ok(offer) = parse_sdp_answer(&msg.body) {
                    let gateway = format!("{}:{}", offer.remote_ip, offer.remote_rtp_port);
                    let (rtp, presses) = (Arc::clone(&rtp), Arc::clone(&presses));
                    tokio::spawn(async move {
                        presses.notified().await;
                        // The gateway hears a key once it speaks.
                        let _ = recv_from(&rtp, Duration::from_secs(5)).await;
                        if let Ok(pressed) = pressed_1() {
                            let _ = rtp.send_to(&pressed, gateway).await;
                        }
                    });
                }
                let (sip, hangs_up) = (Arc::clone(&sip), Arc::clone(&hangs_up));
                tokio::spawn(async move {
                    hangs_up.notified().await;
                    let bye = serialize_sip_request(
                        "BYE",
                        &format!("sip:oneuptime@{from}"),
                        &[
                            ("Via", "SIP/2.0/UDP 127.0.0.1:1;branch=z9hG4bKpersonbye"),
                            ("From", &tagged),
                            ("To", msg.header("from").unwrap_or_default()),
                            ("Call-ID", msg.header("call-id").unwrap_or_default()),
                            ("CSeq", "1 BYE"),
                        ],
                        None,
                    );
                    let _ = sip.send_to(&bye, from).await;
                });
            }
        });
        Ok(Self {
            port,
            rung,
            hang_up,
            press,
            task,
        })
    }
}

/// The key 1, as a phone sends it.
fn pressed_1() -> Result<Vec<u8>, GatewayError> {
    encode_rfc4733_event_packet(&Rfc4733Event {
        payload_type: 101,
        digit: "1",
        end_of_event: true,
        volume: None,
        duration: None,
        sequence_number: 1,
        timestamp: 1600,
        ssrc: 0xdead_beef,
    })
}

/// Somebody who calls the on-call number.
pub struct Caller {
    sip: Arc<UdpSocket>,
    rtp: Arc<UdpSocket>,
    gateway: u16,
    call_id: String,
    /// Whom they talk to, as the gateway answered.
    to: String,
}

impl Caller {
    /// Calls the gateway that listens on `gateway`: the call, and how the gateway answered it.
    pub async fn call(gateway: u16, call_id: &str) -> Result<(Self, SipMessage), TestError> {
        let mut caller = Self {
            sip: udp().await?,
            rtp: udp().await?,
            gateway,
            call_id: call_id.to_string(),
            to: format!("<sip:{ON_CALL_NUMBER}@127.0.0.1>"),
        };
        caller.send_invite().await?;
        loop {
            let (buf, _) = recv_from(&caller.sip, Duration::from_secs(5))
                .await
                .ok_or("the gateway did not answer the call")?;
            let answer = parse_sip_message(&buf)?;
            if answer.is_response && answer.code() >= 200 {
                caller.to = answer.header("to").unwrap_or_default().to_string();
                if answer.code() == 200 {
                    caller.send("ACK", "1 ACK", None).await?;
                }
                return Ok((caller, answer));
            }
        }
    }

    async fn send(&self, method: &str, cseq: &str, body: Option<&str>) -> TestResult {
        let port = port_of(&self.sip)?;
        let mut headers = vec![
            (
                "Via",
                format!("SIP/2.0/UDP 127.0.0.1:{port};branch=z9hG4bK{method}"),
            ),
            ("From", "<sip:+19998887777@pbx.example>;tag=caller".into()),
            ("To", self.to.clone()),
            ("Call-ID", self.call_id.clone()),
            ("CSeq", cseq.to_string()),
            ("Contact", format!("<sip:+19998887777@127.0.0.1:{port}>")),
        ];
        if body.is_some() {
            headers.push(("Content-Type", "application/sdp".into()));
        }
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let uri = format!("sip:{ON_CALL_NUMBER}@127.0.0.1:{}", self.gateway);
        let request = serialize_sip_request(method, &uri, &headers, body);
        self.sip
            .send_to(&request, ("127.0.0.1", self.gateway))
            .await?;
        Ok(())
    }

    /// Sends the call's INVITE, also once more as a PBX does that heard no answer.
    pub async fn send_invite(&self) -> TestResult {
        let offer = build_sdp_offer(&SdpOfferInput {
            local_ip: "127.0.0.1".to_string(),
            local_rtp_port: port_of(&self.rtp)?,
            ..SdpOfferInput::default()
        });
        self.send("INVITE", "1 INVITE", Some(&offer)).await
    }

    /// The next message the gateway sends, up to `limit`.
    pub async fn hears(&self, limit: Duration) -> Result<Option<SipMessage>, TestError> {
        let Some((buf, _)) = recv_from(&self.sip, limit).await else {
            return Ok(None);
        };
        Ok(Some(parse_sip_message(&buf)?))
    }

    /// Whether the gateway hangs up within `limit`.
    pub async fn is_hung_up_on(&self, limit: Duration) -> Result<bool, TestError> {
        let until = Instant::now() + limit;
        while let Some(msg) = self
            .hears(until.saturating_duration_since(Instant::now()))
            .await?
        {
            if msg.method.as_deref() == Some("BYE") {
                let to = msg.header("to").unwrap_or_default().to_string();
                let ok = reply(&msg, 200, "OK", &to, &[], None);
                self.sip.send_to(&ok, ("127.0.0.1", self.gateway)).await?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub async fn hang_up(&self) -> TestResult {
        self.send("BYE", "2 BYE", None).await
    }

    /// Asks the gateway whether it takes calls, as a PBX does.
    pub async fn asks_for_options(gateway: u16) -> Result<SipMessage, TestError> {
        let caller = Self {
            sip: udp().await?,
            rtp: udp().await?,
            gateway,
            call_id: "options@pbx.example".to_string(),
            to: format!("<sip:{ON_CALL_NUMBER}@127.0.0.1>"),
        };
        caller.send("OPTIONS", "1 OPTIONS", None).await?;
        let answer = caller.hears(Duration::from_secs(5)).await?;
        answer.ok_or_else(|| "the gateway did not answer".into())
    }
}
