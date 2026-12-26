//! Custom channels over MQTT (Node's `MqttCustomChannelSender`): a page is published to the
//! company's own broker, at `mqtt://`, `mqtts://`, `ws://` or `wss://`.
//!
//! MQTT 5.0 is spoken first. Its user properties carry the page's signature and its event, with
//! which the app that takes the page knows that it is OneUptime's. A broker that speaks only
//! 3.1.1 gets the page without them.

mod packets;
#[cfg(test)]
mod tests;
mod wire;

use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use ou_http_kit::{sign_oneuptime_webhook, SsrfPolicy, TrustRoots};
use ou_runtime::job_places::WaitsOutside as _;
use percent_encoding::percent_decode_str;
use rand::RngCore as _;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::ClientConfig;
use serde_json::Value;
use tokio_rustls::TlsConnector;
use url::Url;

use self::packets::{Answer, Version, DISCONNECT, PACKET_ID, PUBREL_PACKET};
use self::wire::{dial, Socket, Wire};
use super::{
    find_host_ips, render_mqtt_topic_template, CustomChannelDeliveryOutcome, CustomChannelFailure,
    MqttChannelConfig, CUSTOM_CHANNEL_EVENT_HEADER, CUSTOM_CHANNEL_SIGNATURE_HEADER,
    DEFAULT_MQTT_CLIENT_ID_PREFIX,
};
use crate::another_try::AnotherTry;

/// How long one connection may take, from the first address it tries to the broker's last answer.
const ATTEMPT_TIME: Duration = Duration::from_secs(10);

/// A page as it is published.
struct Publication {
    topic: String,
    body: Vec<u8>,
    qos: u8,
    retain: bool,
    /// What the app that takes it checks it with.
    properties: Vec<(&'static str, String)>,
}

/// What follows when a page was not published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// Nothing: another attempt would end the same.
    GiveUp,
    TryAgain,
    /// The broker ended the connection when it was asked for 5.0. It is tried again, and the
    /// second time in a row 3.1.1 is tried too: some that speak no other end it so.
    TryAgainOrOlder,
    /// The broker speaks only 3.1.1, and is spoken to in it at once.
    SpeakOlder,
}

/// Why a page was not published.
#[derive(Debug, PartialEq, Eq)]
struct Refusal {
    failure: CustomChannelFailure,
    /// Never the broker's address, nor what it is signed in to with.
    why: String,
    next: Next,
}

impl Refusal {
    fn new(failure: CustomChannelFailure, why: impl Into<String>, next: Next) -> Self {
        Self {
            failure,
            why: why.into(),
            next,
        }
    }

    /// The channel cannot be sent to as it is set up.
    fn of_settings(failure: CustomChannelFailure, why: impl Into<String>) -> Self {
        Self::new(failure, why, Next::GiveUp)
    }

    /// The connection failed while `awaited` was waited for.
    fn of(error: &io::Error, awaited: &str) -> Self {
        let is_tls = error
            .get_ref()
            .is_some_and(|inner| inner.is::<rustls::Error>());
        let failure = match error.kind() {
            _ if is_tls => CustomChannelFailure::Certificate,
            io::ErrorKind::ConnectionRefused => CustomChannelFailure::ConnectionRefused,
            io::ErrorKind::TimedOut => CustomChannelFailure::Timeout,
            // What answered is no broker, or none at this address.
            io::ErrorKind::InvalidData => CustomChannelFailure::BrokerRefused,
            _ => CustomChannelFailure::NoAnswer,
        };
        let next = if is_tls { Next::GiveUp } else { Next::TryAgain };
        let why = format!("MQTT {awaited} failed: {}.", failure.reason());
        Self::new(failure, why, next)
    }

    /// The broker refused `what` with one of the codes of 5.0.
    fn with_code(what: &str, code: u8) -> Self {
        let (failure, next) = match code {
            // The user name or the password is wrong, or may not publish there.
            0x86 | 0x87 | 0x8c => (CustomChannelFailure::AuthenticationFailed, Next::GiveUp),
            // It is busy, or away for a moment.
            0x80 | 0x88 | 0x89 | 0x97 | 0x9c | 0x9d | 0x9f => {
                (CustomChannelFailure::BrokerRefused, Next::TryAgain)
            }
            _ => (CustomChannelFailure::BrokerRefused, Next::GiveUp),
        };
        let why = format!("MQTT broker refused {what} (code 0x{code:02x}).");
        Self::new(failure, why, next)
    }

    /// The broker answered with something else than `answer`.
    fn without(answer: Answer) -> Self {
        let why = format!("MQTT broker did not reply with {}.", answer.name());
        Self::new(CustomChannelFailure::BrokerRefused, why, Next::TryAgain)
    }
}

/// A broker that pages may be sent to.
struct Broker<'a> {
    channel: &'a MqttChannelConfig,
    /// Without the user name and the password it may have been written with.
    address: Url,
    ips: Vec<IpAddr>,
    port: u16,
    tls: Option<(TlsConnector, ServerName<'static>)>,
    username: Option<String>,
    password: Option<String>,
}

/// Publishes `payload`, signed with the channel's `secret`, in up to three attempts.
pub(super) async fn publish(
    policy: &SsrfPolicy,
    channel: &MqttChannelConfig,
    secret: Option<&str>,
    event: &str,
    payload: &Value,
    retry_delays: [Duration; 2],
) -> CustomChannelDeliveryOutcome {
    let not_published = |attempts: u32, refusal: Refusal| {
        // A broker names what it refuses for good. A certificate may be renewed, and a host
        // may be found again.
        let is_final =
            refusal.next == Next::GiveUp && refusal.failure == CustomChannelFailure::BrokerRefused;
        let outcome = CustomChannelDeliveryOutcome::not_delivered(refusal.failure, refusal.why);
        CustomChannelDeliveryOutcome {
            attempts,
            another_try: if is_final {
                AnotherTry::Never
            } else {
                outcome.another_try
            },
            ..outcome
        }
    };
    let page = match Publication::new(channel, secret, event, payload) {
        Ok(page) => page,
        Err(refusal) => return not_published(1, refusal),
    };
    let broker = match Broker::find(policy, channel, retry_delays).await {
        Ok(broker) => broker,
        Err(refusal) => return not_published(1, refusal),
    };

    let mut version = Version::V5;
    let mut was_unanswered = false;
    let mut waits = retry_delays.into_iter();
    let mut attempts = 1;
    loop {
        let mut published = broker.publish(version, &page).await;
        let next = published.as_ref().err().map(|refusal| refusal.next);
        let is_unanswered = next == Some(Next::TryAgainOrOlder);
        if next == Some(Next::SpeakOlder) {
            version = Version::V3;
        }
        // One that says nothing may only be away: the next attempt asks it for 5.0 again.
        if next == Some(Next::SpeakOlder) || (is_unanswered && was_unanswered) {
            published = broker.publish(Version::V3, &page).await;
        }
        was_unanswered = is_unanswered;
        let Err(refusal) = published else {
            return CustomChannelDeliveryOutcome {
                delivered: true,
                attempts,
                status_code: None,
                failure: None,
                status_message: format!("Delivered over MQTT (QoS {}).", page.qos),
                mqtt_topic: Some(page.topic),
                another_try: AnotherTry::Never,
            };
        };
        match waits.next().filter(|_| refusal.next != Next::GiveUp) {
            Some(wait) => tokio::time::sleep(wait).await,
            None => return not_published(attempts, refusal),
        }
        attempts += 1;
    }
}

impl Publication {
    fn new(
        channel: &MqttChannelConfig,
        secret: Option<&str>,
        event: &str,
        payload: &Value,
    ) -> Result<Self, Refusal> {
        let topic = render_mqtt_topic_template(&channel.topic_template, payload)
            .map_err(|why| Refusal::of_settings(CustomChannelFailure::UrlRefused, why))?;
        let body = payload.to_string().into_bytes();
        let mut properties = Vec::new();
        if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
            let signature = sign_oneuptime_webhook(secret, &body);
            properties.push((CUSTOM_CHANNEL_SIGNATURE_HEADER, signature));
        }
        properties.push((CUSTOM_CHANNEL_EVENT_HEADER, event.to_owned()));
        Ok(Self {
            topic,
            body,
            qos: channel.qos.min(2),
            retain: channel.retain,
            properties,
        })
    }
}

impl<'a> Broker<'a> {
    /// The broker of `channel`, once each of its addresses is one that may be called.
    async fn find(
        policy: &SsrfPolicy,
        channel: &'a MqttChannelConfig,
        retry_delays: [Duration; 2],
    ) -> Result<Self, Refusal> {
        let refused = |why: &str| Refusal::of_settings(CustomChannelFailure::UrlRefused, why);
        let address = Url::parse(channel.broker_url.trim())
            .map_err(|_| refused("MQTT broker URL is not valid."))?;
        let (scheme, default_port) = match address.scheme() {
            "mqtt" => ("http", 1883),
            "mqtts" => ("https", 8883),
            "ws" => ("http", 80),
            "wss" => ("https", 443),
            _ => {
                return Err(refused(
                    "MQTT broker URL must use mqtt, mqtts, ws, or wss protocol.",
                ))
            }
        };
        let host = address
            .host_str()
            .ok_or_else(|| refused("MQTT broker URL has no host."))?;
        let port = address.port().unwrap_or(default_port);
        let ips = find_host_ips(host, port, retry_delays)
            .await
            .map_err(|(failure, why)| Refusal::of_settings(failure, why))?;
        // The rules are those of a webhook, which know only a webhook's addresses.
        policy
            .validate_url_and_ips(&format!("{scheme}://{host}:{port}/"), &ips)
            .map_err(|_| refused(CustomChannelFailure::UrlRefused.reason()))?;
        Self::at(address, ips, port, channel)
    }

    /// The broker at `address`, whose host name led to `ips`.
    fn at(
        mut address: Url,
        ips: Vec<IpAddr>,
        port: u16,
        channel: &'a MqttChannelConfig,
    ) -> Result<Self, Refusal> {
        let tls = if matches!(address.scheme(), "mqtts" | "wss") {
            let refused =
                |why: String| Refusal::of_settings(CustomChannelFailure::Certificate, why);
            let host = address.host_str().unwrap_or_default();
            let name = ServerName::try_from(host.trim_matches(['[', ']']).to_owned())
                .map_err(|_| refused("Invalid MQTT TLS server name.".to_owned()))?;
            let config = build_mqtt_tls_config(channel).map_err(refused)?;
            Some((TlsConnector::from(config), name))
        } else {
            None
        };

        // What the channel's own fields say goes before what its address does.
        let in_address = |text: &str| percent_decode_str(text).decode_utf8_lossy().into_owned();
        let username = match channel.username.as_deref().map(str::trim) {
            None | Some("") => in_address(address.username()),
            Some(username) => username.to_owned(),
        };
        let password = match channel.password.as_deref() {
            None | Some("") => in_address(address.password().unwrap_or_default()),
            Some(password) => password.to_owned(),
        };
        if address.set_username("").is_err() || address.set_password(None).is_err() {
            let why = "MQTT broker URL has no host.";
            return Err(Refusal::of_settings(CustomChannelFailure::UrlRefused, why));
        }
        let given = |text: String| Some(text).filter(|text| !text.is_empty());
        Ok(Self {
            channel,
            address,
            ips,
            port,
            tls,
            username: given(username),
            password: given(password),
        })
    }

    /// Publishes `page` over a connection of its own.
    async fn publish(&self, version: Version, page: &Publication) -> Result<(), Refusal> {
        self.publish_over(self.connect(), version, page).await
    }

    /// Publishes `page` over the connection that `connect` makes.
    async fn publish_over(
        &self,
        connect: impl Future<Output = io::Result<Wire>> + Send,
        version: Version,
        page: &Publication,
    ) -> Result<(), Refusal> {
        let mut awaited = "connection";
        let attempt = async {
            let wire = connect.await;
            let wire = wire.map_err(|error| Refusal::of(&error, awaited))?;
            self.converse(wire, version, page, &mut awaited).await
        };
        match tokio::time::timeout(ATTEMPT_TIME, attempt).outside().await {
            Ok(published) => published,
            Err(_) => Err(Refusal::new(
                CustomChannelFailure::Timeout,
                format!("MQTT {awaited} timed out."),
                Next::TryAgain,
            )),
        }
    }

    async fn connect(&self) -> io::Result<Wire> {
        let socket = dial(&self.ips, self.port).await?;
        let socket: Box<dyn Socket> = match &self.tls {
            Some((connector, name)) => Box::new(connector.connect(name.clone(), socket).await?),
            None => Box::new(socket),
        };
        if matches!(self.address.scheme(), "ws" | "wss") {
            Wire::over_web_socket(socket, self.address.as_str()).await
        } else {
            Ok(Wire::over(socket))
        }
    }

    /// Signs in and publishes `page`, until the broker says that it has it.
    async fn converse(
        &self,
        mut wire: Wire,
        version: Version,
        page: &Publication,
        awaited: &mut &'static str,
    ) -> Result<(), Refusal> {
        let too_long = |why| Refusal::of_settings(CustomChannelFailure::BrokerRefused, why);
        let (username, password) = (self.username.as_deref(), self.password.as_deref());
        let connect = packets::connect(version, &self.client_id(), username, password);
        let connect = connect.map_err(too_long)?;
        let publish = packets::publish(version, page).map_err(too_long)?;

        let welcome = ask(&mut wire, connect, Answer::Connack, awaited).await;
        let welcome = welcome.map_err(|refusal| Refusal {
            // It ended the connection rather than answer: the version may be why.
            next: match refusal.failure {
                CustomChannelFailure::NoAnswer if version == Version::V5 => Next::TryAgainOrOlder,
                _ => refusal.next,
            },
            ..refusal
        })?;
        read_welcome(version, &welcome)?;
        if page.qos == 0 {
            // The broker does not say that it has the page, so all of it has to be out.
            let published = async {
                wire.send(publish).await?;
                wire.close().await
            };
            return published
                .await
                .map_err(|error| Refusal::of(&error, "PUBLISH"));
        }
        if page.qos == 1 {
            let taken = ask(&mut wire, publish, Answer::Puback, awaited).await?;
            read_acknowledgement(Answer::Puback, &taken)?;
        } else {
            let received = ask(&mut wire, publish, Answer::Pubrec, awaited).await?;
            read_acknowledgement(Answer::Pubrec, &received)?;
            let release = PUBREL_PACKET.to_vec();
            let done = ask(&mut wire, release, Answer::Pubcomp, awaited).await?;
            read_acknowledgement(Answer::Pubcomp, &done)?;
        }
        // It has the page, however the connection ends.
        let _ = wire.close().await;
        Ok(())
    }

    fn client_id(&self) -> String {
        let prefix = match self.channel.client_id_prefix.trim() {
            "" => DEFAULT_MQTT_CLIENT_ID_PREFIX,
            prefix => prefix,
        };
        let mut own = [0; 4];
        rand::rngs::OsRng.fill_bytes(&mut own);
        format!("{prefix}-{}", hex::encode(own))
    }
}

/// Sends a packet and waits for the broker's `answer` to it. Answers with what that says.
async fn ask(
    wire: &mut Wire,
    packet: Vec<u8>,
    answer: Answer,
    awaited: &mut &'static str,
) -> Result<Vec<u8>, Refusal> {
    *awaited = answer.name();
    let said = async {
        wire.send(packet).await?;
        wire.next().await
    };
    let said = said
        .await
        .map_err(|error| Refusal::of(&error, answer.name()))?;
    if said.number == answer as u8 {
        return Ok(said.body);
    }
    if said.number != DISCONNECT {
        return Err(Refusal::without(answer));
    }
    let refusal = Refusal::with_code("to go on", said.body.first().copied().unwrap_or_default());
    let next = match refusal.failure {
        CustomChannelFailure::AuthenticationFailed => Next::GiveUp,
        _ => Next::TryAgain,
    };
    Err(Refusal { next, ..refusal })
}

/// What a broker says to who asks for a session.
fn read_welcome(version: Version, said: &[u8]) -> Result<(), Refusal> {
    let [_, code, properties @ ..] = said else {
        return Err(Refusal::without(Answer::Connack));
    };
    let what = "the connection";
    if version == Version::V5 {
        // One of 3.1.1 answers without properties, even when it lets a 5.0 session in: it would
        // take the properties of a page for a part of the page.
        if properties.is_empty() || matches!(code, 0x01 | 0x84) {
            let why = "MQTT broker does not speak MQTT 5.0.";
            let failure = CustomChannelFailure::BrokerRefused;
            return Err(Refusal::new(failure, why, Next::SpeakOlder));
        }
        return match code {
            0 => Ok(()),
            code => Err(Refusal::with_code(what, *code)),
        };
    }
    let (failure, next) = match code {
        0 => return Ok(()),
        3 => (CustomChannelFailure::BrokerRefused, Next::TryAgain),
        4 | 5 => (CustomChannelFailure::AuthenticationFailed, Next::GiveUp),
        _ => (CustomChannelFailure::BrokerRefused, Next::GiveUp),
    };
    let why = format!("MQTT broker refused {what} (code {code}).");
    Err(Refusal::new(failure, why, next))
}

/// What a broker says of the page. Only one of 5.0 gives a code, and need not when it took it.
fn read_acknowledgement(answer: Answer, said: &[u8]) -> Result<(), Refusal> {
    match said.strip_prefix(&PACKET_ID) {
        None => Err(Refusal::without(answer)),
        Some([code, ..]) if *code >= 0x80 => Err(Refusal::with_code("the message", *code)),
        Some(_) => Ok(()),
    }
}

fn build_mqtt_tls_config(cfg: &MqttChannelConfig) -> Result<Arc<ClientConfig>, String> {
    let mut extra_certs = Vec::new();
    if let Some(ca_pem) = cfg
        .ca_cert_pem
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for cert_res in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            let cert = cert_res.map_err(|e| format!("Invalid MQTT CA certificate PEM: {e}"))?;
            extra_certs.push(cert);
        }
    }
    let roots = if extra_certs.is_empty() {
        TrustRoots::of_process().store()
    } else {
        TrustRoots::of_process().with_extra(extra_certs).store()
    };

    let builder = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("Failed configuring MQTT TLS protocol versions: {e}"))?
    .with_root_certificates(roots);
    let client_cfg = match (
        cfg.client_cert_pem
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        cfg.client_key_pem
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(cert_pem), Some(key_pem)) => {
            let mut chain = Vec::new();
            for cert_res in CertificateDer::pem_slice_iter(cert_pem.as_bytes()) {
                chain.push(
                    cert_res.map_err(|e| format!("Invalid MQTT client certificate PEM: {e}"))?,
                );
            }
            let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
                .map_err(|e| format!("Invalid MQTT client private key PEM: {e}"))?;
            builder
                .with_client_auth_cert(chain, key)
                .map_err(|e| format!("Invalid MQTT client TLS credentials: {e}"))?
        }
        _ => builder.with_no_client_auth(),
    };
    Ok(Arc::new(client_cfg))
}
