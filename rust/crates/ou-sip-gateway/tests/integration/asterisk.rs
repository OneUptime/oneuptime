//! Calls through a real PBX: Asterisk (one of the PBXs the docs name, and
//! what FreePBX runs on), started for each test on loopback ports of its own
//! with a configuration of the test's own.
//!
//! - Outbound calls over UDP, placed through the control API, answered by
//!   extensions that press each keypad answer (1, 2, 3) as RFC 4733 events,
//!   and by ones that play the key in the audio (heard by Goertzel); a busy
//!   extension, and a password Asterisk refuses.
//! - Outbound calls over TLS, Asterisk's certificate trusted through the
//!   endpoint's CA, with RTP and with SDES-SRTP, and over UDP with SDES-SRTP;
//!   without the CA, the certificate refused.
//! - An inbound call Asterisk places to the gateway: the Incoming Call
//!   Policy webhook is asked, the greeting is spoken, the first responder is
//!   busy, the second answers and is bridged to the caller.
//! - A page and an inbound call that go on for longer than 40 seconds, with
//!   Asterisk's default for direct media: once two phones talk, it has them
//!   send each other their sound directly.
//! - The trunk's registration with Asterisk's registrar, the control API's
//!   OPTIONS check, and the registration taken back on stop.
//!
//! Asterisk records what it hears from the gateway (MixMonitor), and the
//! tests look for the gateway's voice (the synthetic voice's 440 Hz) in it
//! and, on the bridged call, for the responder's tone (Milliwatt's 1004 Hz):
//! so the media went both ways, encrypted too.
//!
//! Asterisk is not in the repository: the tests run where `OU_TEST_ASTERISK`
//! names its binary (`/usr/sbin/asterisk` of the `asterisk` package), with
//! its modules in `OU_TEST_ASTERISK_MODULES` and its data in
//! `OU_TEST_ASTERISK_DATA` when they are not where the package puts them.
//! Elsewhere they say so and pass, unless `OU_TEST_REQUIRE_SERVICES=1` (as
//! in CI) makes that a failure.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use serde_json::{json, Value};
use tokio::process::{Child, Command};
use tokio::time::Instant;

use crate::common::{post_json, HttpRecorder, TestError, TestResult};
use ou_sip_gateway::g711::parse_wav_to_pcm16_mono8k;
use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::registrar::{SipRegistrar, SipRegistrarConfig, SipRegistrationState};
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::srtp::SipSrtpMode;
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use ou_sip_gateway::verify_gateway_signature;

const SECRET: &str = "asterisk-e2e-gateway-secret";
const PBX_USER: &str = "oneuptime";
const PBX_PASSWORD: &str = "pbx-secret";
/// One whose calls Asterisk connects as it does by default: with direct media.
const DIRECT_USER: &str = "oneuptime-direct";
/// Asterisk stays in between, and sends its sound to where it hears the gateway.
const THROUGH_ASTERISK: &str = "direct_media = no\nrtp_symmetric = yes\n";
/// The synthetic voice's tone, and Milliwatt's.
const VOICE_HZ: f64 = 440.0;
const MILLIWATT_HZ: f64 = 1004.0;

/// Where Asterisk is, when the machine has it.
struct Install {
    binary: PathBuf,
    modules: PathBuf,
    data: PathBuf,
}

fn services_required() -> bool {
    matches!(
        std::env::var("OU_TEST_REQUIRE_SERVICES")
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Ok("1" | "true" | "yes")
    )
}

fn install() -> Result<Option<Install>, TestError> {
    let var = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let Some(binary) = var("OU_TEST_ASTERISK") else {
        if services_required() {
            return Err(
                "OU_TEST_ASTERISK is not set, and OU_TEST_REQUIRE_SERVICES asks for every service"
                    .into(),
            );
        }
        eprintln!("skipped: OU_TEST_ASTERISK names no Asterisk");
        return Ok(None);
    };
    Ok(Some(Install {
        binary: PathBuf::from(binary),
        modules: PathBuf::from(
            var("OU_TEST_ASTERISK_MODULES")
                .unwrap_or_else(|| "/usr/lib/x86_64-linux-gnu/asterisk/modules".to_string()),
        ),
        data: PathBuf::from(
            var("OU_TEST_ASTERISK_DATA").unwrap_or_else(|| "/usr/share/asterisk".to_string()),
        ),
    }))
}

/// A port free for both UDP and TCP on loopback.
fn free_port() -> Result<u16, TestError> {
    for _ in 0..100 {
        let tcp = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = tcp.local_addr()?.port();
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    Err("no port is free for both UDP and TCP".into())
}

/// A certificate authority of the test's own, and the certificate it signed
/// for Asterisk's TLS transport (127.0.0.1).
struct Pki {
    ca_pem: String,
    cert_pem: String,
    key_pem: String,
}

fn pki() -> Result<Pki, TestError> {
    let mut ca = CertificateParams::new(Vec::<String>::new())?;
    ca.distinguished_name
        .push(DnType::CommonName, "OneUptime Asterisk Test CA");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate()?)?;
    let key = KeyPair::generate()?;
    let leaf = CertificateParams::new(vec!["127.0.0.1".to_string()])?.signed_by(&key, &issuer)?;
    Ok(Pki {
        ca_pem: issuer.pem(),
        cert_pem: leaf.pem(),
        key_pem: key.serialize_pem(),
    })
}

/// The modules the tests' Asterisk loads, and no others.
const MODULES: &[&str] = &[
    "res_timing_timerfd.so",
    "res_pjproject.so",
    "res_sorcery_config.so",
    "res_sorcery_memory.so",
    "res_sorcery_memory_cache.so",
    "res_sorcery_astdb.so",
    "res_pjsip.so",
    "res_pjsip_session.so",
    "res_pjsip_pubsub.so",
    "chan_pjsip.so",
    "res_pjsip_authenticator_digest.so",
    "res_pjsip_endpoint_identifier_user.so",
    "res_pjsip_registrar.so",
    "res_pjsip_sdp_rtp.so",
    "res_pjsip_caller_id.so",
    "res_pjsip_logger.so",
    "res_rtp_asterisk.so",
    "res_srtp.so",
    "codec_ulaw.so",
    "codec_alaw.so",
    "codec_a_mu.so",
    "format_wav.so",
    "pbx_config.so",
    "app_dial.so",
    "app_senddtmf.so",
    "app_mixmonitor.so",
    "app_milliwatt.so",
    "func_timeout.so",
    "res_clioriginate.so",
    "bridge_simple.so",
    "bridge_native_rtp.so",
];

/// Asterisk, running with a configuration of the test's own.
struct Asterisk {
    child: Child,
    binary: PathBuf,
    conf: PathBuf,
    udp: u16,
    tls: u16,
    dir: tempfile::TempDir,
}

impl Asterisk {
    /// Asterisk, its UDP and TLS transports on ports of its own; with
    /// `gateway_inbound_port`, its `gateway-in` endpoint is the gateway's
    /// inbound side listening there.
    async fn start(
        install: &Install,
        pki: &Pki,
        gateway_inbound_port: Option<u16>,
    ) -> Result<Self, TestError> {
        let dir = tempfile::Builder::new().prefix("ou-asterisk-").tempdir()?;
        for sub in ["etc", "lib", "spool", "run", "log", "keys", "cache", "rec"] {
            std::fs::create_dir_all(dir.path().join(sub))?;
        }
        let at = |sub: &str| dir.path().join(sub).display().to_string();
        let etc = dir.path().join("etc");
        let (udp, tls) = (free_port()?, free_port()?);
        // Even ports below the kernel's ephemeral ones, a range per test.
        let rtp_start = 20_000 + 2 * (std::process::id() % 5_000);

        std::fs::write(
            etc.join("asterisk.conf"),
            format!(
                "[directories]\n\
                 astetcdir => {}\n\
                 astmoddir => {}\n\
                 astvarlibdir => {}\n\
                 astdbdir => {}\n\
                 astkeydir => {}\n\
                 astdatadir => {}\n\
                 astspooldir => {}\n\
                 astrundir => {}\n\
                 astlogdir => {}\n\
                 astcachedir => {}\n\
                 \n\
                 [options]\n\
                 verbose = 3\n",
                at("etc"),
                install.modules.display(),
                at("lib"),
                at("lib"),
                at("keys"),
                install.data.display(),
                at("spool"),
                at("run"),
                at("log"),
                at("cache"),
            ),
        )?;
        let modules: String = MODULES.iter().map(|m| format!("load => {m}\n")).collect();
        std::fs::write(
            etc.join("modules.conf"),
            format!("[modules]\nautoload = no\n{modules}"),
        )?;
        std::fs::write(
            etc.join("logger.conf"),
            "[general]\n[logfiles]\nconsole => notice,warning,error,verbose\n",
        )?;
        std::fs::write(
            etc.join("rtp.conf"),
            format!(
                "[general]\nrtpstart = {rtp_start}\nrtpend = {}\n",
                rtp_start + 200
            ),
        )?;
        let cert = dir.path().join("keys/asterisk.crt");
        let key = dir.path().join("keys/asterisk.key");
        std::fs::write(&cert, &pki.cert_pem)?;
        std::fs::write(&key, &pki.key_pem)?;

        // The gateway's trunk: an endpoint per way it hears keys and carries
        // media, each its own Digest user.
        let endpoint = |name: &str, extra: &str| {
            format!(
                "[{name}]\ntype = endpoint\ncontext = from-oneuptime\ndisallow = all\n\
                 allow = ulaw,alaw\nauth = {name}-auth\nidentify_by = username,auth_username\n\
                 {extra}\n\
                 [{name}-auth]\ntype = auth\nauth_type = userpass\nusername = {name}\n\
                 password = {PBX_PASSWORD}\n\n"
            )
        };
        // TLS 1.2: pjproject's default method is TLS 1.0, which the gateway
        // refuses (as Node.js did: its minimum is TLS 1.2).
        let mut pjsip = format!(
            "[transport-udp]\ntype = transport\nprotocol = udp\nbind = 127.0.0.1:{udp}\n\n\
             [transport-tls]\ntype = transport\nprotocol = tls\nbind = 127.0.0.1:{tls}\n\
             method = tlsv1_2\ncert_file = {}\npriv_key_file = {}\n\n",
            cert.display(),
            key.display(),
        );
        pjsip.push_str(&endpoint(
            PBX_USER,
            &format!("{THROUGH_ASTERISK}dtmf_mode = rfc4733\naors = oneuptime\n"),
        ));
        pjsip.push_str("[oneuptime]\ntype = aor\nmax_contacts = 5\nremove_existing = yes\n\n");
        pjsip.push_str(&endpoint(
            "oneuptime-inband",
            &format!("{THROUGH_ASTERISK}dtmf_mode = inband\n"),
        ));
        pjsip.push_str(&endpoint(DIRECT_USER, "dtmf_mode = rfc4733\n"));
        pjsip.push_str(&endpoint(
            "oneuptime-srtp",
            &format!(
                "{THROUGH_ASTERISK}dtmf_mode = rfc4733\nmedia_encryption = sdes\n\
                 media_encryption_optimistic = no\n"
            ),
        ));
        // Phones, which are Asterisk's own: whatever they are called with or call comes back to it.
        pjsip.push_str(&format!(
            "[phone]\ntype = endpoint\ncontext = phones\ndisallow = all\nallow = ulaw,alaw\n\
             dtmf_mode = rfc4733\nidentify_by = username\nfrom_user = phone\naors = phone\n\n\
             [phone]\ntype = aor\ncontact = sip:127.0.0.1:{udp}\n\n"
        ));
        if let Some(port) = gateway_inbound_port {
            for (name, media) in [
                ("gateway-in", "direct_media = no\n"),
                ("gateway-direct", ""),
            ] {
                pjsip.push_str(&format!(
                    "[{name}]\ntype = endpoint\ncontext = from-gateway-in\ndisallow = all\n\
                     allow = ulaw\ndtmf_mode = rfc4733\naors = {name}\n\
                     from_user = +19998887777\n{media}\n\
                     [{name}]\ntype = aor\ncontact = sip:+14155550100@127.0.0.1:{port}\n\n"
                ));
            }
        }
        std::fs::write(etc.join("pjsip.conf"), pjsip)?;

        let rec = at("rec");
        std::fs::write(
            etc.join("extensions.conf"),
            format!(
                "[from-oneuptime]\n\
                 ; 1001, 1002, 1003: answer, record what is heard, press the last digit.\n\
                 exten => _100X,1,Answer()\n \
                 same => n,MixMonitor({rec}/both-${{UNIQUEID}}.wav,r({rec}/heard-${{UNIQUEID}}.wav))\n \
                 same => n,Wait(1)\n \
                 same => n,SendDTMF(${{EXTEN:-1}},250,250)\n \
                 same => n,Wait(10)\n \
                 same => n,Hangup()\n\
                 ; 2001: a responder who answers with a tone, for three seconds.\n\
                 exten => 2001,1,Answer()\n \
                 same => n,Set(TIMEOUT(absolute)=3)\n \
                 same => n,Milliwatt()\n\
                 ; 2002: a responder who is busy.\n\
                 exten => 2002,1,Busy(5)\n\
                 ; 3 and one of the numbers above: the same, at a phone.\n\
                 exten => _3X.,1,Dial(PJSIP/${{EXTEN:1}}@phone)\n\
                 \n\
                 [phones]\n\
                 exten => _100X,1,Goto(from-oneuptime,${{EXTEN}},1)\n\
                 ; 2003: a responder who talks for longer than 40 seconds.\n\
                 exten => 2003,1,Answer()\n \
                 same => n,Set(TIMEOUT(absolute)=45)\n \
                 same => n,Milliwatt()\n\
                 ; 4000: the on-call number.\n\
                 exten => 4000,1,Dial(PJSIP/gateway-direct)\n\
                 \n\
                 [from-gateway-in]\n\
                 ; The caller: on the line, recording, until the gateway hangs up.\n\
                 exten => s,1,MixMonitor({rec}/both-inbound.wav,r({rec}/heard-inbound.wav))\n \
                 same => n,Wait(60)\n \
                 same => n,Hangup()\n"
            ),
        )?;

        let conf = etc.join("asterisk.conf");
        let log = std::fs::File::create(dir.path().join("console.log"))?;
        let child = Command::new(&install.binary)
            .arg("-C")
            .arg(&conf)
            .args(["-f", "-n"])
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()?;
        let mut asterisk = Self {
            child,
            binary: install.binary.clone(),
            conf,
            udp,
            tls,
            dir,
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if asterisk
                .cli("core waitfullybooted")
                .await
                .contains("fully booted")
            {
                break;
            }
            if let Ok(Some(status)) = asterisk.child.try_wait() {
                return Err(format!("Asterisk exited ({status}):\n{}", asterisk.log()).into());
            }
            if Instant::now() >= deadline {
                return Err(format!("Asterisk did not start:\n{}", asterisk.log()).into());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        // Its SIP goes to the log a failure shows.
        asterisk.cli("pjsip set logger on").await;
        Ok(asterisk)
    }

    /// Runs one command on its console: what it printed.
    async fn cli(&self, command: &str) -> String {
        let run = Command::new(&self.binary)
            .arg("-C")
            .arg(&self.conf)
            .args(["-rx", command])
            .stdin(Stdio::null())
            .output();
        match tokio::time::timeout(Duration::from_secs(20), run).await {
            Ok(Ok(output)) => String::from_utf8_lossy(&output.stdout).into_owned(),
            _ => String::new(),
        }
    }

    fn whole_log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("console.log")).unwrap_or_default()
    }

    /// Whether the gateway has answered `times` requests to have its sound elsewhere.
    fn has_moved_the_sound(&self, times: usize) -> bool {
        // What the gateway calls its sound when it answers a description.
        let answers = self.whole_log().matches("s=OneUptime Inbound SIP").count();
        answers >= times
    }

    /// The end of its log.
    fn log(&self) -> String {
        let log = self.whole_log();
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(200)..].join("\n")
    }

    fn recordings(&self, prefix: &str) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(self.dir.path().join("rec"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with(prefix))
                    })
                    .collect()
            })
            .unwrap_or_default();
        found.sort();
        found
    }

    /// What Asterisk heard on the next call it recorded (a `heard-` file
    /// not in `before`), once the recording is closed.
    async fn heard_after(&self, before: &[PathBuf]) -> Result<Vec<i16>, TestError> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let new: Vec<PathBuf> = self
                .recordings("heard-")
                .into_iter()
                .filter(|path| !before.contains(path))
                .collect();
            if let [path] = new.as_slice() {
                if let Some(samples) = self.closed_recording(path).await {
                    return Ok(samples);
                }
            }
            if Instant::now() >= deadline {
                return Err(format!("no recording of the call: {new:?}\n{}", self.log()).into());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// A recording's samples once Asterisk has hung up all active channels and finalized the WAV
    /// RIFF header (no fixed post-write sleep required).
    async fn closed_recording(&self, path: &Path) -> Option<Vec<i16>> {
        if !self
            .cli("core show channels count")
            .await
            .contains("0 active channels")
        {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let riff_size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
        if bytes.len() <= 44 || riff_size.saturating_add(8) != bytes.len() {
            return None;
        }
        parse_wav_to_pcm16_mono8k(&bytes).ok()
    }

    async fn stop(mut self) {
        self.cli("core stop now").await;
        let _ = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await;
    }
}

/// How long `samples` (8 kHz) hold a tone of `hz`, in milliseconds: the 50
/// ms windows, louder than a whisper, whose energy is mostly at `hz`.
fn tone_ms(samples: &[i16], hz: f64) -> u64 {
    const WINDOW: usize = 400;
    let coefficient = 2.0 * (2.0 * std::f64::consts::PI * hz / 8000.0).cos();
    let mut ms = 0;
    for window in samples.as_chunks::<WINDOW>().0 {
        let energy: f64 = window.iter().map(|&s| f64::from(s).powi(2)).sum();
        if energy / (WINDOW as f64) < 300.0_f64.powi(2) {
            continue;
        }
        let (mut s1, mut s2) = (0.0_f64, 0.0_f64);
        for &sample in window {
            let s0 = f64::from(sample) + coefficient * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = s1 * s1 + s2 * s2 - coefficient * s1 * s2;
        if 2.0 * power / (WINDOW as f64 * energy) > 0.5 {
            ms += 50;
        }
    }
    ms
}

fn synthetic() -> TtsPreference {
    TtsPreference::Only(TtsBackendKind::Synthetic)
}

async fn gateway() -> Result<(SipVoiceGatewayServer, String), TestError> {
    let server = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some(SECRET.to_string()),
        tts_engine: synthetic(),
        ..GatewayServerConfig::default()
    });
    let port = server.start().await?;
    Ok((server, format!("http://127.0.0.1:{port}")))
}

/// A signed `/call` the gateway answers when it is over (`sync`): what it
/// answered, and what its status callback was told.
async fn call(
    url: &str,
    callbacks: &HttpRecorder,
    id: &str,
    to: &str,
    sip: Value,
) -> Result<(Value, Value), TestError> {
    let base = &callbacks.base_url;
    let (status, answer) = post_json(
        &format!("{url}/call"),
        &json!({
            "callId": id,
            "to": to,
            "from": "+15550001111",
            "message": "Critical alert: the production database is down. Press 1 to acknowledge, 2 to escalate, or 3 to resolve.",
            "sync": true,
            "repeatCount": 1,
            "dtmfTimeoutMs": 8000,
            "ringTimeoutMs": 15000,
            "statusCallbackUrl": format!("{base}/status/{id}"),
            "actions": {
                "1": format!("{base}/action/{id}/acknowledge"),
                "2": format!("{base}/action/{id}/escalate"),
                "3": format!("{base}/action/{id}/resolve"),
            },
            "sip": sip,
        }),
        Some(SECRET),
    )
    .await?;
    if status != 200 {
        return Err(format!("{id}: /call answered {status}: {answer}").into());
    }
    let outcome = callbacks
        .wait_for(&format!("/status/{id}"), Duration::from_secs(5))
        .await
        .ok_or_else(|| format!("{id}: no status callback"))?;
    if !verify_gateway_signature(
        &outcome.raw_body,
        outcome.signature.as_deref(),
        Some(SECRET),
    ) {
        return Err(format!("{id}: the status callback is not signed").into());
    }
    Ok((answer, outcome.json))
}

fn sip_over(transport: &str, port: u16, user: &str) -> Value {
    json!({
        "pbxHost": "127.0.0.1",
        "pbxPort": port,
        "transport": transport,
        "username": user,
        "password": PBX_PASSWORD,
    })
}

const KEYS: [(&str, &str); 3] = [("1", "acknowledge"), ("2", "escalate"), ("3", "resolve")];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outbound_calls_over_udp_take_each_keypad_answer_from_asterisk() -> TestResult {
    let Some(install) = install()? else {
        return Ok(());
    };
    let asterisk = Asterisk::start(&install, &pki()?, None).await?;
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway().await?;

    // Pressed as RFC 4733 events, and played in the audio (Goertzel).
    for (user, label) in [(PBX_USER, "rfc4733"), ("oneuptime-inband", "inband")] {
        for (digit, action) in KEYS {
            let id = format!("asterisk-udp-{label}-{digit}");
            let before = asterisk.recordings("heard-");
            let (answer, outcome) = call(
                &url,
                &callbacks,
                &id,
                &format!("100{digit}"),
                sip_over("udp", asterisk.udp, user),
            )
            .await?;
            assert_eq!(
                answer["outcome"],
                "answered",
                "{id}: {answer}\n{}",
                asterisk.log()
            );
            assert_eq!(
                answer["dtmfDigit"],
                digit,
                "{id}: {answer}\n{}",
                asterisk.log()
            );
            assert_eq!(outcome["status"], "answered", "{id}: {outcome}");
            assert_eq!(outcome["dtmfDigit"], digit, "{id}: {outcome}");
            let pressed = callbacks
                .wait_for(&format!("/action/{id}/{action}"), Duration::from_secs(5))
                .await
                .ok_or_else(|| format!("{id}: no {action} callback"))?;
            assert_eq!(pressed.json, json!({"callId": id, "digit": digit}));
            assert!(verify_gateway_signature(
                &pressed.raw_body,
                pressed.signature.as_deref(),
                Some(SECRET)
            ));
            let heard = asterisk.heard_after(&before).await?;
            assert!(
                tone_ms(&heard, VOICE_HZ) >= 300,
                "{id}: Asterisk did not hear the alert ({} ms of it)",
                tone_ms(&heard, VOICE_HZ)
            );
        }
    }

    // A responder who is busy, and a password Asterisk refuses.
    let (busy, outcome) = call(
        &url,
        &callbacks,
        "asterisk-busy",
        "2002",
        sip_over("udp", asterisk.udp, PBX_USER),
    )
    .await?;
    assert_eq!(busy["outcome"], "busy", "{busy}\n{}", asterisk.log());
    assert_eq!(busy["sipStatusCode"], 486, "{busy}");
    assert_eq!(outcome["status"], "busy", "{outcome}");
    let mut wrong = sip_over("udp", asterisk.udp, PBX_USER);
    wrong["password"] = json!("not-the-password");
    let (refused, _) = call(&url, &callbacks, "asterisk-refused", "1001", wrong).await?;
    assert_eq!(refused["outcome"], "failed", "{refused}");
    assert!(
        matches!(refused["sipStatusCode"].as_u64(), Some(401 | 403 | 407)),
        "{refused}"
    );
    assert!(callbacks
        .find("/action/asterisk-refused/acknowledge")
        .is_none());

    server.stop().await;
    asterisk.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outbound_calls_over_tls_and_udp_with_and_without_srtp() -> TestResult {
    let Some(install) = install()? else {
        return Ok(());
    };
    let pki = pki()?;
    let asterisk = Asterisk::start(&install, &pki, None).await?;
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway().await?;

    let over_tls = |user: &str, srtp: &str| {
        let mut sip = sip_over("tls", asterisk.tls, user);
        sip["customCaPem"] = json!(pki.ca_pem);
        sip["srtpMode"] = json!(srtp);
        sip
    };
    let mut udp_srtp = sip_over("udp", asterisk.udp, "oneuptime-srtp");
    udp_srtp["srtpMode"] = json!("required");

    for (id, digit, sip) in [
        ("asterisk-tls-rtp", "1", over_tls(PBX_USER, "off")),
        (
            "asterisk-tls-srtp",
            "2",
            over_tls("oneuptime-srtp", "required"),
        ),
        (
            "asterisk-tls-srtp-optional",
            "1",
            over_tls("oneuptime-srtp", "optional"),
        ),
        ("asterisk-udp-srtp", "3", udp_srtp),
    ] {
        let before = asterisk.recordings("heard-");
        let (answer, outcome) = call(&url, &callbacks, id, &format!("100{digit}"), sip).await?;
        assert_eq!(
            answer["outcome"],
            "answered",
            "{id}: {answer}\n{}",
            asterisk.log()
        );
        assert_eq!(
            answer["dtmfDigit"],
            digit,
            "{id}: {answer}\n{}",
            asterisk.log()
        );
        assert_eq!(outcome["status"], "answered", "{id}: {outcome}");
        let heard = asterisk.heard_after(&before).await?;
        assert!(
            tone_ms(&heard, VOICE_HZ) >= 300,
            "{id}: Asterisk did not hear the alert ({} ms of it)",
            tone_ms(&heard, VOICE_HZ)
        );
    }

    // Without the CA, Asterisk's certificate is refused before any request.
    let (status, refused) = post_json(
        &format!("{url}/test"),
        &json!({"sip": {"pbxHost": "127.0.0.1", "pbxPort": asterisk.tls, "transport": "tls"}}),
        Some(SECRET),
    )
    .await?;
    assert_eq!(status, 500, "{refused}");
    assert_eq!(
        refused["error"], "unable to verify the first certificate",
        "{refused}"
    );

    server.stop().await;
    asterisk.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_inbound_call_from_asterisk_reaches_the_policy_and_is_bridged_to_the_responder(
) -> TestResult {
    let Some(install) = install()? else {
        return Ok(());
    };
    // The app's Incoming Call Policy: greet the caller, dial the first
    // responder (busy), then the second.
    let hooks = HttpRecorder::start().await?;
    let base = hooks.base_url.clone();
    hooks.respond_with(move |path, body| {
        match path {
            "/voice" => json!([
                {"action": "say", "text": "Connecting you to the engineer on call.", "language": "en-US"},
                {"action": "dial", "to": "2002", "from": "+14155550100", "timeoutSeconds": 10,
                 "statusCallbackUrl": format!("{base}/dial-status/1")},
            ]),
            "/dial-status/1" if body["status"] == "busy" => json!([
                {"action": "say", "text": "The engineer is busy. Trying the next one."},
                {"action": "dial", "to": "2001", "from": "+14155550100", "timeoutSeconds": 10,
                 "statusCallbackUrl": format!("{base}/dial-status/2")},
            ]),
            _ => json!([{"action": "hangup"}]),
        }
        .to_string()
    });

    let inbound_port = free_port()?;
    let asterisk = Asterisk::start(&install, &pki()?, Some(inbound_port)).await?;
    let inbound = inbound(&hooks, &asterisk, inbound_port, PBX_USER);
    inbound.start().await?;

    let originated = asterisk
        .cli("channel originate PJSIP/gateway-in extension s@from-gateway-in")
        .await;
    let completed = hooks
        .wait_for("/dial-status/2", Duration::from_secs(45))
        .await;
    let voice = hooks.find("/voice").ok_or_else(|| {
        format!(
            "the policy was never asked: {originated}\n{}",
            asterisk.log()
        )
    })?;
    assert!(verify_gateway_signature(
        &voice.raw_body,
        voice.signature.as_deref(),
        Some(SECRET)
    ));
    assert_eq!(voice.json["from"], "+19998887777", "{}", voice.json);
    assert_eq!(voice.json["to"], "+14155550100", "{}", voice.json);
    let call_id = voice.json["callId"].clone();
    assert!(
        call_id.as_str().is_some_and(|id| !id.is_empty()),
        "{}",
        voice.json
    );

    let busy = hooks
        .find("/dial-status/1")
        .ok_or_else(|| format!("the first responder was never dialed\n{}", asterisk.log()))?;
    assert_eq!(busy.json["status"], "busy", "{}", busy.json);
    assert_eq!(busy.json["callId"], call_id);
    let completed = completed
        .ok_or_else(|| format!("the second responder was never bridged\n{}", asterisk.log()))?;
    assert!(verify_gateway_signature(
        &completed.raw_body,
        completed.signature.as_deref(),
        Some(SECRET)
    ));
    assert_eq!(completed.json["status"], "completed", "{}", completed.json);
    assert_eq!(completed.json["callerHungUp"], false, "{}", completed.json);
    assert!(
        completed.json["duration"].as_u64().unwrap_or_default() >= 2,
        "{}",
        completed.json
    );

    // The caller heard the greeting, then the responder through the bridge.
    let heard = asterisk.heard_after(&[]).await?;
    assert!(
        tone_ms(&heard, VOICE_HZ) >= 300,
        "the caller did not hear the greeting ({} ms of it)",
        tone_ms(&heard, VOICE_HZ)
    );
    assert!(
        tone_ms(&heard, MILLIWATT_HZ) >= 1_500,
        "the caller did not hear the responder ({} ms of them)",
        tone_ms(&heard, MILLIWATT_HZ)
    );

    inbound.stop().await;
    asterisk.stop().await;
    Ok(())
}

/// The gateway for incoming calls at `port`, which asks `hooks` what to do with a caller and dials
/// through `asterisk` as `user`.
fn inbound(hooks: &HttpRecorder, asterisk: &Asterisk, port: u16, user: &str) -> SipInboundServer {
    SipInboundServer::new(SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: port,
        transport: SipInboundTransportMode::Udp,
        local_ip: Some("127.0.0.1".to_string()),
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: format!("{}/voice", hooks.base_url),
        gateway_secret: Some(SECRET.to_string()),
        // The responders are dialed through Asterisk.
        outbound_sip: Some(SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(asterisk.udp),
            transport: SipTransportKind::Udp,
            username: Some(user.to_string()),
            password: Some(PBX_PASSWORD.to_string()),
            ..SipEndpointConfig::default()
        }),
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: Some(SipSrtpMode::Off),
        frame_interval_ms: None,
        tts: Arc::new(TtsEngine::new(TtsEngineConfig {
            engine_preference: synthetic(),
            ..TtsEngineConfig::default()
        })),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_is_heard_and_answered_at_a_phone_asterisk_connects_directly() -> TestResult {
    let Some(install) = install()? else {
        return Ok(());
    };
    let asterisk = Asterisk::start(&install, &pki()?, None).await?;
    asterisk.cli("rtp set debug on").await;
    asterisk.cli("core set verbose 5").await;
    let callbacks = HttpRecorder::start().await?;
    let (server, url) = gateway().await?;
    let sip = sip_over("udp", asterisk.udp, DIRECT_USER);
    let (answer, _) = call(&url, &callbacks, "direct", "31001", sip).await?;
    assert_eq!(
        answer["outcome"],
        "answered",
        "{answer}\n{}",
        asterisk.log()
    );
    assert_eq!(answer["dtmfDigit"], "1", "{answer}\n{}", asterisk.log());
    assert!(asterisk.has_moved_the_sound(1), "{}", asterisk.log());
    let heard = asterisk.heard_after(&[]).await?;
    assert!(
        tone_ms(&heard, VOICE_HZ) >= 300,
        "the phone did not hear the alert ({} ms of it), {} samples, loudest {:?}, loud windows {}, recordings {:?} {:?}\n==WHOLE LOG\n{}\n==END",
        tone_ms(&heard, VOICE_HZ),
        heard.len(),
        heard.iter().map(|s| i32::from(*s).abs()).max(),
        heard.chunks(400).filter(|w| w.iter().any(|s| i32::from(*s).abs() > 500)).count(),
        asterisk.recordings("heard-"),
        asterisk.recordings("both-"),
        asterisk.whole_log()
    );
    server.stop().await;
    asterisk.stop().await;
    Ok(())
}

macro_rules! again {
    ($($name:ident)+) => {
        $(#[test]
        fn $name() -> TestResult {
            a_page_is_heard_and_answered_at_a_phone_asterisk_connects_directly()
        })+
    };
}
again! { phone_01 phone_02 phone_03 phone_04 phone_05 phone_06 phone_07 phone_08 phone_09 phone_10 phone_11 phone_12 phone_13 phone_14 phone_15 phone_16 phone_17 phone_18 phone_19 phone_20 }

/// Asterisk hangs up after 32 seconds on one who does not answer what it asks inside a call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conversation_asterisk_connects_directly_goes_on_for_longer_than_40_seconds() -> TestResult
{
    let Some(install) = install()? else {
        return Ok(());
    };
    let hooks = HttpRecorder::start().await?;
    let base = hooks.base_url.clone();
    hooks.respond_with(move |path, _| {
        match path {
            "/voice" => json!([
                {"action": "dial", "to": "32003", "from": "+14155550100", "timeoutSeconds": 10,
                 "statusCallbackUrl": format!("{base}/dial-status/1")},
            ]),
            _ => json!([{"action": "hangup"}]),
        }
        .to_string()
    });
    let port = free_port()?;
    let asterisk = Asterisk::start(&install, &pki()?, Some(port)).await?;
    let gateway = inbound(&hooks, &asterisk, port, DIRECT_USER);
    gateway.start().await?;

    asterisk
        .cli("channel originate PJSIP/4000@phone extension s@from-gateway-in")
        .await;
    let talked = hooks
        .wait_for("/dial-status/1", Duration::from_secs(75))
        .await
        .ok_or_else(|| format!("the conversation has no end\n{}", asterisk.log()))?;
    assert_eq!(talked.json["status"], "completed", "{}", talked.json);
    assert!(
        talked.json["duration"].as_u64().unwrap_or_default() > 40,
        "{}\n{}",
        talked.json,
        asterisk.log()
    );
    // The caller's phone and that of the other one.
    assert!(asterisk.has_moved_the_sound(3), "{}", asterisk.log());
    let heard = asterisk.heard_after(&[]).await?;
    assert!(
        tone_ms(&heard, MILLIWATT_HZ) >= 40_000,
        "the caller heard {} ms of the other one",
        tone_ms(&heard, MILLIWATT_HZ)
    );
    gateway.stop().await;
    asterisk.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_trunk_registers_with_asterisk_and_the_control_api_checks_it() -> TestResult {
    let Some(install) = install()? else {
        return Ok(());
    };
    let asterisk = Asterisk::start(&install, &pki()?, None).await?;
    let sip = SipEndpointConfig {
        pbx_host: "127.0.0.1".to_string(),
        pbx_port: f64::from(asterisk.udp),
        transport: SipTransportKind::Udp,
        username: Some(PBX_USER.to_string()),
        password: Some(PBX_PASSWORD.to_string()),
        ..SipEndpointConfig::default()
    };
    let registrar = SipRegistrar::new(SipRegistrarConfig {
        sip: sip.clone(),
        expires_seconds: Some(120.0),
        contact_host: Some("127.0.0.1".to_string()),
        contact_port: Some(5099),
        ..SipRegistrarConfig::default()
    });
    assert!(
        registrar.start().await,
        "{:?}\n{}",
        registrar.status(),
        asterisk.log()
    );
    assert_eq!(registrar.status().state, SipRegistrationState::Registered);
    let contact = "oneuptime/sip:oneuptime@127.0.0.1:5099";
    let contacts = asterisk.cli("pjsip show contacts").await;
    assert!(contacts.contains(contact), "{contacts}");

    let server = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some(SECRET.to_string()),
        tts_engine: synthetic(),
        default_sip: Some(sip),
        registrar: Some(registrar.clone()),
        ..GatewayServerConfig::default()
    });
    let url = format!("http://127.0.0.1:{}", server.start().await?);
    let (status, checked) = post_json(&format!("{url}/test"), &json!({}), Some(SECRET)).await?;
    assert_eq!(status, 200, "{checked}");
    assert_eq!(checked["ok"], true, "{checked}");
    assert_eq!(
        checked["sipRegistration"]["state"], "registered",
        "{checked}"
    );

    // Stopping takes the registration back.
    registrar.stop().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let contacts = asterisk.cli("pjsip show contacts").await;
        if !contacts.contains(contact) {
            break;
        }
        assert!(Instant::now() < deadline, "still registered: {contacts}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    server.stop().await;
    asterisk.stop().await;
    Ok(())
}
