//! The gateway's settings and its start (`Index.ts`): every variable the
//! chart and Docker Compose set, read with the Node.js gateway's names,
//! defaults and leniency.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ou_config::EnvSource;
use ou_runtime::printing::print;
use ou_runtime::LogStream;

use crate::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use crate::js;
use crate::registrar::{SipRegistrar, SipRegistrarConfig};
use crate::server::{GatewayServerConfig, SipVoiceGatewayServer};
use crate::srtp::SipSrtpMode;
use crate::transaction::SipTimers;
use crate::transport::{SipEndpointConfig, SipTransportKind};
use crate::tts::{TtsEngine, TtsEngineConfig, TtsPreference};
use crate::GatewayError;

/// What the gateway was configured with.
#[derive(Debug, Clone)]
pub struct GatewaySettings {
    /// `PORT` (3500): the control API's port.
    pub port: u16,
    /// `BIND_HOST` (`0.0.0.0`): the address the control API and inbound SIP listen on.
    pub bind_host: String,
    /// The PBX the gateway calls through, when `SIP_PBX_HOST` names one.
    pub default_sip: Option<SipEndpointConfig>,
    /// `TTS_ENGINE` (`auto`).
    pub tts_engine: TtsPreference,
    /// `PIPER_VOICES_DIR` (`/voices`).
    pub piper_voices_dir: String,
    /// `RTP_PORT_MIN` and `RTP_PORT_MAX` (10000 to 10200).
    pub rtp_port_min: f64,
    pub rtp_port_max: f64,
    /// `GATEWAY_SECRET`: what requests and callbacks are signed with.
    pub gateway_secret: Option<String>,
    /// `SIP_SRTP_MODE` (`off`).
    pub srtp_mode: SipSrtpMode,
    /// `INCOMING_CALL_WEBHOOK_URL`: inbound calls are taken when it is set.
    pub incoming_call_webhook_url: String,
    /// `SIP_LISTEN_PORT` (5060).
    pub sip_listen_port: u16,
    /// `SIP_LISTEN_TRANSPORT` (both).
    pub listen_transport: SipInboundTransportMode,
    /// `SIP_INBOUND_ALLOWED_IPS`: the peers inbound calls are taken from; no calls when empty.
    pub allowed_ips: Vec<String>,
    /// `SIP_LOCAL_IP`: the address advertised in SIP and SDP.
    pub local_ip: Option<String>,
    /// `SIP_REGISTER_ENABLED` (false).
    pub register_enabled: bool,
    /// `SIP_REGISTER_EXPIRES` (300).
    pub register_expires: f64,
    /// `SIP_AUTH_USERNAME`: the Digest user, when it is not `SIP_USERNAME`.
    pub auth_username: Option<String>,
    /// `SIP_PUBLIC_HOST`, else `SIP_REGISTER_CONTACT_HOST`, else `SIP_LOCAL_IP`: the
    /// registered Contact's host.
    pub contact_host: Option<String>,
}

/// `process.env[name] || undefined`.
fn set(env: &EnvSource, name: &str) -> Option<String> {
    env.get(name)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// `readNumberEnv`: unset or empty is `fallback`, as is anything `Number()`
/// does not read as a finite number above 0.
fn number(env: &EnvSource, name: &str, fallback: f64) -> f64 {
    let Some(raw) = set(env, name) else {
        return fallback;
    };
    let parsed = js::number_from_str(&raw);
    if parsed.is_finite() && parsed > 0.0 {
        parsed
    } else {
        fallback
    }
}

/// A port setting: a [`number`] a socket can listen on. The Node.js gateway
/// stopped at start on one it could not (a fraction, or above 65535).
fn port(env: &EnvSource, name: &str, fallback: u16) -> Result<u16, GatewayError> {
    let value = number(env, name, f64::from(fallback));
    if js::is_integer(value) && value <= 65_535.0 {
        // A positive integer in range.
        return Ok(value as u16);
    }
    Err(GatewayError::Message(format!(
        "{name}: options.port should be >= 0 and < 65536. Received type number ({}).",
        js::number_to_string(value)
    )))
}

/// `PORT`, the control API's port, as the image's health check asks it.
pub fn control_port(env: &EnvSource) -> Result<u16, GatewayError> {
    port(env, "PORT", 3500)
}

/// `readBooleanEnv`: `true`, `1` or `yes`, `false`, `0` or `no`, in any case
/// and with spaces around; anything else is `fallback`.
fn boolean(env: &EnvSource, name: &str, fallback: bool) -> bool {
    let Some(raw) = set(env, name) else {
        return fallback;
    };
    match ou_config::js::trim(&raw).to_lowercase().as_str() {
        "true" | "1" | "yes" => true,
        "false" | "0" | "no" => false,
        _ => fallback,
    }
}

impl GatewaySettings {
    /// Reads the settings from `env`; an error for a port no socket takes.
    pub fn from_env(env: &EnvSource) -> Result<Self, GatewayError> {
        let pbx_host =
            ou_config::js::trim(&set(env, "SIP_PBX_HOST").unwrap_or_default()).to_string();
        let transport = SipTransportKind::parse_lenient(
            &set(env, "SIP_TRANSPORT").unwrap_or_else(|| "udp".into()),
        );
        let tts_engine =
            TtsPreference::parse_lenient(&set(env, "TTS_ENGINE").unwrap_or_else(|| "auto".into()));
        let piper_voices_dir =
            set(env, "PIPER_VOICES_DIR").unwrap_or_else(|| "/voices".to_string());
        let rtp_port_min = number(env, "RTP_PORT_MIN", 10_000.0);
        let rtp_port_max = number(env, "RTP_PORT_MAX", 10_200.0);
        let srtp_mode =
            SipSrtpMode::parse_lenient(&set(env, "SIP_SRTP_MODE").unwrap_or_else(|| "off".into()));
        let local_ip = set(env, "SIP_LOCAL_IP");

        let default_sip = (!pbx_host.is_empty()).then(|| SipEndpointConfig {
            pbx_port: number(env, "SIP_PBX_PORT", 5060.0),
            transport,
            domain: Some(set(env, "SIP_DOMAIN").unwrap_or_else(|| pbx_host.clone())),
            username: set(env, "SIP_USERNAME"),
            password: set(env, "SIP_PASSWORD"),
            from_number: set(env, "SIP_FROM_NUMBER"),
            local_ip: local_ip.clone(),
            custom_ca_pem: None,
            reject_unauthorized: None,
            rtp_port_min: Some(rtp_port_min),
            rtp_port_max: Some(rtp_port_max),
            srtp_mode: Some(srtp_mode),
            timers: SipTimers::default(),
            pbx_host: pbx_host.clone(),
        });

        let contact_host = [
            set(env, "SIP_PUBLIC_HOST"),
            set(env, "SIP_REGISTER_CONTACT_HOST"),
            local_ip.clone(),
        ]
        .into_iter()
        .flatten()
        .next()
        .map(|host| ou_config::js::trim(&host).to_string())
        .filter(|host| !host.is_empty());

        Ok(Self {
            port: port(env, "PORT", 3500)?,
            bind_host: set(env, "BIND_HOST").unwrap_or_else(|| "0.0.0.0".to_string()),
            default_sip,
            tts_engine,
            piper_voices_dir,
            rtp_port_min,
            rtp_port_max,
            gateway_secret: set(env, "GATEWAY_SECRET"),
            srtp_mode,
            incoming_call_webhook_url: ou_config::js::trim(
                &set(env, "INCOMING_CALL_WEBHOOK_URL").unwrap_or_default(),
            )
            .to_string(),
            sip_listen_port: port(env, "SIP_LISTEN_PORT", 5060)?,
            listen_transport: SipInboundTransportMode::parse_lenient(
                &set(env, "SIP_LISTEN_TRANSPORT").unwrap_or_else(|| "both".into()),
            ),
            allowed_ips: set(env, "SIP_INBOUND_ALLOWED_IPS")
                .unwrap_or_default()
                .split(',')
                .map(|ip| ou_config::js::trim(ip).to_string())
                .filter(|ip| !ip.is_empty())
                .collect(),
            local_ip,
            register_enabled: boolean(env, "SIP_REGISTER_ENABLED", false),
            register_expires: number(env, "SIP_REGISTER_EXPIRES", 300.0),
            auth_username: set(env, "SIP_AUTH_USERNAME")
                .map(|user| ou_config::js::trim(&user).to_string())
                .filter(|user| !user.is_empty()),
            contact_host,
        })
    }

    fn tts(&self) -> TtsEngine {
        TtsEngine::new(TtsEngineConfig {
            engine_preference: self.tts_engine,
            piper_voices_dir: Some(self.piper_voices_dir.clone()),
            ..TtsEngineConfig::default()
        })
    }
}

/// For how long a gateway that is stopped lets the calls in progress go on. Docker Compose and the
/// Helm chart wait longer than that before they kill it.
const CALLS_GO_ON_FOR: Duration = Duration::from_secs(60);

/// Starts the gateway as `env` says, and runs it until SIGTERM or SIGINT:
/// the inbound SIP server when `INCOMING_CALL_WEBHOOK_URL` is set, the
/// trunk's registration when `SIP_REGISTER_ENABLED` is, and the control API.
/// Once stopped it takes no new call, and lets those in progress come to their end.
pub async fn run(env: &EnvSource) -> Result<(), GatewayError> {
    run_until(env, wait_for_shutdown_signal()).await
}

async fn run_until(
    env: &EnvSource,
    shutdown: impl Future<Output = ()>,
) -> Result<(), GatewayError> {
    let settings = GatewaySettings::from_env(env)?;

    // The file NODE_EXTRA_CA_CERTS names is read now, as Node read it as it
    // started: one that cannot be read is said so once, here.
    let _ = ou_http_kit::TrustRoots::of_process();

    if settings
        .default_sip
        .as_ref()
        .is_some_and(|sip| crate::own_pbx::is_this_host(&sip.pbx_host))
    {
        crate::own_pbx::let_this_host_be_called();
    }
    if settings.gateway_secret.is_none() {
        tracing::error!(
            "GATEWAY_SECRET is not set, so this gateway places no calls: anyone who reaches it could have it call. Set the same secret here and in OneUptime (SIP_VOICE_GATEWAY_SECRET with Docker Compose), and start it again."
        );
    }
    if !settings.incoming_call_webhook_url.is_empty() && settings.allowed_ips.is_empty() {
        tracing::error!(
            "SIP_INBOUND_ALLOWED_IPS is empty, so this gateway takes no incoming calls. Set it to the addresses of your telephone system, with commas between them, and start it again."
        );
    }

    let mut inbound: Option<SipInboundServer> = None;
    if !settings.incoming_call_webhook_url.is_empty() {
        crate::callbacks::let_oneuptime_be_called(&settings.incoming_call_webhook_url);
        let server = SipInboundServer::new(SipInboundServerConfig {
            listen_host: Some(settings.bind_host.clone()),
            listen_port: settings.sip_listen_port,
            transport: settings.listen_transport,
            local_ip: settings.local_ip.clone(),
            allowed_ips: settings.allowed_ips.clone(),
            incoming_call_webhook_url: settings.incoming_call_webhook_url.clone(),
            gateway_secret: settings.gateway_secret.clone(),
            outbound_sip: settings.default_sip.clone(),
            rtp_port_min: Some(settings.rtp_port_min),
            rtp_port_max: Some(settings.rtp_port_max),
            srtp_mode: Some(settings.srtp_mode),
            frame_interval_ms: None,
            tts: Arc::new(settings.tts()),
        });
        let (udp_port, tcp_port) = server.start().await?;
        let said = format!("OneUptime Inbound SIP UAS listening (UDP:{udp_port}, TCP:{tcp_port})");
        print(LogStream::Stdout, &said);
        inbound = Some(server);
    }

    let mut registrar: Option<SipRegistrar> = None;
    if settings.register_enabled {
        if let Some(sip) = settings.default_sip.clone() {
            let host = sip.pbx_host.clone();
            let pbx_port = js::number_to_string(sip.pbx_port);
            let started = SipRegistrar::new(SipRegistrarConfig {
                sip,
                auth_username: settings.auth_username.clone(),
                expires_seconds: Some(settings.register_expires),
                contact_host: settings.contact_host.clone(),
                contact_port: inbound.as_ref().map(|_| settings.sip_listen_port),
                ..SipRegistrarConfig::default()
            });
            let first = started.clone();
            tokio::spawn(async move {
                first.start().await;
            });
            let said = format!(
                "OneUptime SIP REGISTER enabled for {host}:{pbx_port} (expires={}s)",
                js::number_to_string(settings.register_expires)
            );
            print(LogStream::Stdout, &said);
            registrar = Some(started);
        }
    }

    let server = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: settings.port,
        host: Some(settings.bind_host.clone()),
        gateway_secret: settings.gateway_secret.clone(),
        default_sip: settings.default_sip.clone(),
        tts_engine: settings.tts_engine,
        piper_voices_dir: Some(settings.piper_voices_dir.clone()),
        inbound_sip_enabled: inbound.is_some(),
        inbound_sip_listen_port: inbound.as_ref().map(|_| settings.sip_listen_port),
        registrar: registrar.clone(),
        ..GatewayServerConfig::default()
    });
    let bound_port = server.start().await?;
    let said = format!("OneUptime SIP Voice Gateway listening on port {bound_port}");
    print(LogStream::Stdout, &said);

    shutdown.await;
    let said = format!(
        "OneUptime SIP Voice Gateway is stopping: it takes no new calls, and those in progress go on for up to {} seconds",
        CALLS_GO_ON_FOR.as_secs()
    );
    print(LogStream::Stdout, &said);

    let stop_registrar = async {
        if let Some(registrar) = registrar.as_ref() {
            registrar.stop().await;
        }
    };
    let finish_inbound = async {
        if let Some(inbound) = inbound.as_ref() {
            inbound.finish(CALLS_GO_ON_FOR).await;
        }
    };
    tokio::join!(
        stop_registrar,
        server.finish(CALLS_GO_ON_FOR),
        finish_inbound
    );
    Ok(())
}

async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    match (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) {
        (Ok(mut terminate), Ok(mut interrupt)) => {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        }
        _ => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn defaults_are_the_node_gateways() -> Result<(), GatewayError> {
        let settings = GatewaySettings::from_env(&env(&[]))?;
        assert_eq!(settings.port, 3500);
        assert_eq!(settings.bind_host, "0.0.0.0");
        assert!(settings.default_sip.is_none());
        assert_eq!(settings.tts_engine, TtsPreference::Auto);
        assert_eq!(settings.piper_voices_dir, "/voices");
        assert_eq!(settings.rtp_port_min, 10_000.0);
        assert_eq!(settings.rtp_port_max, 10_200.0);
        assert_eq!(settings.srtp_mode, SipSrtpMode::Off);
        assert_eq!(settings.sip_listen_port, 5060);
        assert_eq!(settings.listen_transport, SipInboundTransportMode::Both);
        assert!(!settings.register_enabled);
        assert_eq!(settings.register_expires, 300.0);
        Ok(())
    }

    #[test]
    fn every_setting_is_read_by_its_name() -> Result<(), GatewayError> {
        let settings = GatewaySettings::from_env(&env(&[
            ("PORT", "3600"),
            ("BIND_HOST", "127.0.0.1"),
            ("SIP_PBX_HOST", " pbx.corp "),
            ("SIP_PBX_PORT", "5061"),
            ("SIP_TRANSPORT", "TLS"),
            ("SIP_DOMAIN", "corp"),
            ("SIP_USERNAME", "trunk"),
            ("SIP_PASSWORD", "pw"),
            ("SIP_FROM_NUMBER", "+1555"),
            ("SIP_LOCAL_IP", "10.0.0.2"),
            ("SIP_SRTP_MODE", "Required"),
            ("TTS_ENGINE", "espeak-ng"),
            ("PIPER_VOICES_DIR", "/models"),
            ("RTP_PORT_MIN", "20000"),
            ("RTP_PORT_MAX", "20100"),
            ("GATEWAY_SECRET", "s"),
            (
                "INCOMING_CALL_WEBHOOK_URL",
                " http://app:3002/notification/incoming-call/voice ",
            ),
            ("SIP_LISTEN_PORT", "5070"),
            ("SIP_LISTEN_TRANSPORT", "tcp"),
            ("SIP_INBOUND_ALLOWED_IPS", "10.0.0.1, ,10.0.0.9"),
            ("SIP_REGISTER_ENABLED", " Yes "),
            ("SIP_REGISTER_EXPIRES", "600"),
            ("SIP_AUTH_USERNAME", " auth-id "),
            ("SIP_REGISTER_CONTACT_HOST", "203.0.113.9"),
        ]))?;
        assert_eq!(settings.port, 3600);
        assert_eq!(settings.bind_host, "127.0.0.1");
        let sip = settings
            .default_sip
            .as_ref()
            .ok_or_else(|| GatewayError::Message("no PBX".into()))?;
        assert_eq!(sip.pbx_host, "pbx.corp");
        assert_eq!(sip.pbx_port, 5061.0);
        assert_eq!(sip.transport, SipTransportKind::Tls);
        assert_eq!(sip.domain.as_deref(), Some("corp"));
        assert_eq!(sip.username.as_deref(), Some("trunk"));
        assert_eq!(sip.password.as_deref(), Some("pw"));
        assert_eq!(sip.from_number.as_deref(), Some("+1555"));
        assert_eq!(sip.local_ip.as_deref(), Some("10.0.0.2"));
        assert_eq!(sip.srtp_mode, Some(SipSrtpMode::Required));
        assert_eq!(sip.rtp_port_min, Some(20_000.0));
        assert_eq!(
            settings.tts_engine,
            TtsPreference::Only(crate::tts::TtsBackendKind::EspeakNg)
        );
        assert_eq!(settings.piper_voices_dir, "/models");
        assert_eq!(settings.gateway_secret.as_deref(), Some("s"));
        assert_eq!(
            settings.incoming_call_webhook_url,
            "http://app:3002/notification/incoming-call/voice"
        );
        assert_eq!(settings.sip_listen_port, 5070);
        assert_eq!(settings.listen_transport, SipInboundTransportMode::Tcp);
        assert_eq!(settings.allowed_ips, vec!["10.0.0.1", "10.0.0.9"]);
        assert!(settings.register_enabled);
        assert_eq!(settings.register_expires, 600.0);
        assert_eq!(settings.auth_username.as_deref(), Some("auth-id"));
        assert_eq!(settings.contact_host.as_deref(), Some("203.0.113.9"));
        Ok(())
    }

    #[test]
    fn lenient_values_fall_back_as_node_did() -> Result<(), GatewayError> {
        let settings = GatewaySettings::from_env(&env(&[
            ("SIP_PBX_HOST", "pbx"),
            ("SIP_PBX_PORT", "-1"),
            ("SIP_TRANSPORT", " tls"),
            ("RTP_PORT_MIN", "abc"),
            ("SIP_REGISTER_ENABLED", "maybe"),
            ("SIP_PUBLIC_HOST", "pub.example"),
            ("SIP_REGISTER_CONTACT_HOST", "ignored"),
        ]))?;
        let sip = settings
            .default_sip
            .as_ref()
            .ok_or_else(|| GatewayError::Message("no PBX".into()))?;
        assert_eq!(sip.pbx_port, 5060.0);
        // Not trimmed before it is compared, as Node compared it.
        assert_eq!(sip.transport, SipTransportKind::Udp);
        assert_eq!(sip.domain.as_deref(), Some("pbx"));
        assert_eq!(settings.rtp_port_min, 10_000.0);
        assert!(!settings.register_enabled);
        assert_eq!(settings.contact_host.as_deref(), Some("pub.example"));
        assert!(GatewaySettings::from_env(&env(&[("PORT", "3500.5")])).is_err());
        assert!(GatewaySettings::from_env(&env(&[("PORT", "70000")])).is_err());
        assert!(control_port(&env(&[("PORT", "70000")])).is_err());
        assert_eq!(control_port(&env(&[("PORT", "not-a-number")]))?, 3500);
        assert_eq!(control_port(&env(&[]))?, 3500);
        Ok(())
    }

    #[tokio::test]
    async fn run_until_starts_and_cleanly_shuts_down_control_inbound_and_registrar(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Ports for the control API and for inbound SIP, and one where no PBX listens.
        let pbx_port = ou_runtime::testing::port_of_its_own()?.to_string();
        let control_port_str = ou_runtime::testing::port_of_its_own()?.to_string();
        let sip_listen_port_str = ou_runtime::testing::port_of_its_own()?.to_string();

        let cfg = env(&[
            ("PORT", &control_port_str),
            ("BIND_HOST", "127.0.0.1"),
            ("TTS_ENGINE", "synthetic"),
            ("INCOMING_CALL_WEBHOOK_URL", "http://127.0.0.1:1/webhook"),
            ("SIP_LISTEN_PORT", &sip_listen_port_str),
            ("SIP_LISTEN_TRANSPORT", "both"),
            ("SIP_PBX_HOST", "127.0.0.1"),
            ("SIP_PBX_PORT", &pbx_port),
            ("SIP_TRANSPORT", "tcp"),
            ("SIP_REGISTER_ENABLED", "true"),
            ("SIP_REGISTER_EXPIRES", "60"),
        ]);

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            run_until(&cfg, async {
                let _ = rx.await;
            })
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _ = tx.send(());
        handle.await??;

        // Out-of-range PORT returns immediately through run().
        let bad_env = env(&[("PORT", "70000")]);
        assert!(run(&bad_env).await.is_err());
        Ok(())
    }
}
