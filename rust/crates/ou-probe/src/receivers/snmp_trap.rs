//! Passive UDP SNMP v1/v2c/v3 Trap & Inform receiver (`SnmpTrapReceiver`).
//!
//! Decodes incoming SNMP traps and informs using `monitors::snmp`'s BER codec, maps SNMPv1
//! generic/enterprise traps to RFC 3584 notification OIDs, has `snmp_v3` judge SNMPv3 messages,
//! acknowledges informs, applies the probe's limit a minute, and batches forwards to
//! `POST /probe/snmp-trap/batch`. What OneUptime does not take now waits ([`super::waiting`]).

use crate::client::{ProbeApiClient, SnmpTrapBatchAnswer};
use crate::monitors::snmp::{
    acknowledge_snmp_inform, ber_read_tlv, decode_snmp_message, peek_snmp_version, trap_value_text,
    SnmpMessage, SnmpVersion, PDU_INFORM_REQUEST, PDU_TRAP_V1, PDU_TRAP_V2,
};
use crate::receivers::receive_times::ReceiveTimes;
use crate::receivers::recent_informs::{Inform, RecentInforms};
use crate::receivers::snmp_v3::{
    engine_id, shown, written, Notification, Outcome, SnmpV3, SnmpV3TrapUser,
};
use crate::receivers::waiting::{Forwarder, Forwards, Sent, Waiting};
use crate::receivers::{
    forward_with_retries, normalize_source_ip, receive_and_forward, recv_from_any, take_one,
    ForwardFailure, RateLimiter,
};
use crate::wire::{SnmpTrap, SnmpTrapVarbind};
use chrono::{DateTime, Utc};
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

/// OID carrying the notification identifier in SNMPv2c/v3 traps (`snmpTrapOID.0`).
pub const SNMP_TRAP_OID_VARBIND: &str = "1.3.6.1.6.3.1.1.4.1.0";
/// Traps held waiting for OneUptime, at least: the limit a minute when it is more
/// (`MAX_SNMP_TRAPS_WAITING_TO_FORWARD`).
pub const MAX_BUFFERED_SNMP_TRAPS: usize = 2000;
/// Maximum traps sent per HTTP batch request.
pub const SNMP_TRAP_FLUSH_BATCH_SIZE: usize = 50;
/// How long a OneUptime that answered it has no batch route is sent one trap at a time, before the
/// route is asked for again (`SNMP_TRAP_BATCH_ROUTE_RETRY_AFTER_MS`).
const BATCH_ROUTE_ASKED_AGAIN_AFTER: Duration = Duration::from_secs(5 * 60);
/// The SNMPv3 datagrams that are judged a second. Each may cost a digest for many users, so that
/// a sender who knows one user name could keep the probe busy with forged ones
/// (`MAX_SNMP_V3_DATAGRAMS_PER_SECOND`).
const MAX_V3_DATAGRAMS_A_SECOND: u32 = 2000;
/// How long SNMPv3 datagrams wait for the first users once OneUptime is there
/// (`USERS_LOAD_WAIT_MS`), and how many of them (`MAX_DATAGRAMS_WAITING_FOR_USERS`).
const USERS_AWAITED_FOR: Duration = Duration::from_secs(60);
const MAX_DATAGRAMS_WAITING_FOR_USERS: usize = 1000;

/// Maps an SNMPv1 generic-trap number (`0..=6`) and enterprise OID to its RFC 3584 v2 OID.
pub fn map_v1_trap_oid(enterprise: &str, generic_trap: i64, specific_trap: i64) -> String {
    match generic_trap {
        0 => "1.3.6.1.6.3.1.1.5.1".to_string(), // coldStart
        1 => "1.3.6.1.6.3.1.1.5.2".to_string(), // warmStart
        2 => "1.3.6.1.6.3.1.1.5.3".to_string(), // linkDown
        3 => "1.3.6.1.6.3.1.1.5.4".to_string(), // linkUp
        4 => "1.3.6.1.6.3.1.1.5.5".to_string(), // authenticationFailure
        5 => "1.3.6.1.6.3.1.1.5.6".to_string(), // egpNeighborLoss
        _ => format!("{}.0.{}", enterprise.trim_end_matches('.'), specific_trap),
    }
}

/// The trap that OneUptime is told of. None for a message that does not say which trap it is.
fn trap_of(
    notification: Notification,
    sender: String,
    received_at: DateTime<Utc>,
) -> Option<SnmpTrap> {
    let message = notification.message;
    let trap_oid = match &message.v1_trap {
        Some(v1) => map_v1_trap_oid(&v1.enterprise, v1.generic_trap, v1.specific_trap),
        None => {
            let mut varbinds = message.varbinds.iter();
            let named = varbinds.find(|varbind| varbind.oid == SNMP_TRAP_OID_VARBIND);
            named?.value.to_display_string()
        }
    };
    let varbinds = message
        .varbinds
        .iter()
        .map(|varbind| SnmpTrapVarbind {
            oid: varbind.oid.clone(),
            value: trap_value_text(&varbind.value),
        })
        .collect();
    let snmp_version = match message.version {
        SnmpVersion::V1 => "1",
        SnmpVersion::V2c => "2c",
        SnmpVersion::V3 => "3",
    };
    let v3 = message.v3.as_ref();
    Some(SnmpTrap {
        source_ip_address: sender,
        trap_oid,
        snmp_version: snmp_version.to_string(),
        received_at,
        varbinds,
        is_inform: (message.pdu_tag == PDU_INFORM_REQUEST).then_some(true),
        security_name: v3.map(|v3| v3.user_name.clone()),
        security_level: v3.map(|v3| v3.security_level),
        engine_id: notification.engine_id.map(hex::encode_upper),
        signed_by: notification.signed_by,
        context_name: v3
            .map(|v3| shown(&v3.context_name))
            .filter(|name| !name.is_empty()),
        community: message.community,
    })
}

/// A v1 or v2c trap or inform, with the acknowledgement of an inform.
fn read_community_message(datagram: &[u8]) -> Result<(SnmpMessage, Option<Vec<u8>>), String> {
    let message = decode_snmp_message(datagram).map_err(|error| error.to_string())?;
    match message.pdu_tag {
        PDU_TRAP_V1 | PDU_TRAP_V2 => Ok((message, None)),
        PDU_INFORM_REQUEST => {
            let (_, inform, _) = ber_read_tlv(datagram).map_err(|error| error.to_string())?;
            let answer = acknowledge_snmp_inform(inform).map_err(|error| error.to_string())?;
            Ok((message, Some(answer)))
        }
        other => Err(format!(
            "it is neither a trap nor an inform but a PDU 0x{other:02x}"
        )),
    }
}

/// About what a trap takes of the memory while it waits.
fn bytes_of(trap: &SnmpTrap) -> usize {
    let varbind_bytes =
        |varbind: &SnmpTrapVarbind| size_of_val(varbind) + varbind.oid.len() + varbind.value.len();
    size_of_val(trap) + trap.varbinds.iter().map(varbind_bytes).sum::<usize>()
}

fn is_snmp_v3(datagram: &[u8]) -> bool {
    peek_snmp_version(datagram).is_ok_and(|version| version == SnmpVersion::V3)
}

/// Stateful UDP SNMP Trap & Inform receiver with the probe's limit a minute and batch forwarding.
#[derive(Debug, Clone)]
pub struct SnmpTrapReceiver {
    client: ProbeApiClient,
    limiter: Arc<RateLimiter>,
    v3_limiter: Arc<RateLimiter>,
    /// `PROBE_SNMP_ENGINE_ID`.
    configured_engine_id: Option<String>,
    engine_id: Arc<OnceLock<Vec<u8>>>,
    v3: Arc<Mutex<SnmpV3>>,
    /// Whether OneUptime has named the SNMPv3 users, once at least.
    users_known: Arc<watch::Sender<bool>>,
    heard: Arc<Mutex<Heard>>,
    times: Arc<ReceiveTimes>,
    waiting: Arc<Mutex<Waiting<SnmpTrap>>>,
    flush_batch_size: usize,
    batch_is_full: Arc<Notify>,
    forwarder: Arc<Forwarder<SnmpTrap>>,
    /// Until when OneUptime is sent one trap at a time, for it has no batch route.
    one_at_a_time_until: Arc<Mutex<Option<Instant>>>,
}

/// The traps and informs that were taken.
#[derive(Debug, Default)]
struct Heard {
    last_at: Option<DateTime<Utc>>,
    informs: RecentInforms,
}

impl SnmpTrapReceiver {
    /// Creates a new `SnmpTrapReceiver`, which forwards `rate_limit_per_minute` traps a minute at
    /// most, whoever sends them, and holds as many waiting for OneUptime, 2,000 at least
    /// (`maxWaiting` of Node's `SnmpTrapForwarder`).
    pub fn new(client: ProbeApiClient, rate_limit_per_minute: u32) -> Self {
        let limiter = RateLimiter::per_minute(rate_limit_per_minute);
        let most_waiting = MAX_BUFFERED_SNMP_TRAPS.max(limiter.limit() as usize);
        Self {
            client,
            limiter: Arc::new(limiter),
            v3_limiter: Arc::new(RateLimiter::per_second(MAX_V3_DATAGRAMS_A_SECOND)),
            configured_engine_id: None,
            engine_id: Arc::default(),
            v3: Arc::default(),
            users_known: Arc::new(watch::Sender::new(false)),
            heard: Arc::default(),
            times: Arc::default(),
            waiting: Arc::new(Mutex::new(Waiting::new(most_waiting, bytes_of))),
            flush_batch_size: SNMP_TRAP_FLUSH_BATCH_SIZE,
            batch_is_full: Arc::default(),
            forwarder: Arc::new(Forwarder::new("SNMP traps", true)),
            one_at_a_time_until: Arc::default(),
        }
    }

    /// The receiver with the SNMP engine ID that the setting `PROBE_SNMP_ENGINE_ID` names.
    pub fn with_engine_id(mut self, configured: Option<String>) -> Self {
        self.configured_engine_id = configured;
        self
    }

    /// The probe's SNMP engine ID. It is made of the probe's ID, so it is known once the probe is
    /// registered.
    fn engine_id(&self) -> &[u8] {
        self.engine_id.get_or_init(|| {
            let probe_id = self.client.probe_id();
            engine_id(self.configured_engine_id.as_deref(), probe_id.as_deref())
        })
    }

    /// Replaces the authorized SNMPv3 USM user table, preserving multiple credentials
    /// sharing the same `user_name` across devices or projects.
    pub fn set_v3_users(&self, users: Vec<SnmpV3TrapUser>) {
        self.v3.lock().replace_users(users);
        self.users_known.send_replace(true);
    }

    /// Makes the keys of new users beside the receiver, so that the first traps of many devices
    /// do not wait for them.
    pub async fn prepare_v3_keys(&self) {
        let users = self.v3.lock().users();
        let prepared = tokio::task::spawn_blocking(move || {
            for user in users {
                user.prepare_keys();
            }
        });
        if let Err(error) = prepared.await {
            tracing::warn!("Could not prepare the keys of the SNMPv3 trap users: {error}");
        }
    }

    /// Returns the total number of configured SNMPv3 trap credentials across all usernames.
    pub fn v3_user_count(&self) -> usize {
        self.v3.lock().user_count()
    }

    /// Current number of traps that wait for OneUptime.
    #[cfg(test)]
    pub fn buffered_count(&self) -> usize {
        self.waiting.lock().len() + self.forwarder.kept_count()
    }

    /// What the probe's page says of the receiver: its engine ID, which some devices have to be
    /// told, its users, when the last trap came, and the SNMPv3 traps it refused.
    pub fn report(&self) -> Map<String, Value> {
        let now = Utc::now();
        let engine_id = hex::encode_upper(self.engine_id());
        let refusals = self.v3.lock().reported_refusals(now);
        let mut report = Map::new();
        report.insert("engineId".to_string(), json!(engine_id));
        report.insert("userCount".to_string(), json!(self.v3_user_count()));
        report.insert("refusals".to_string(), Value::Array(refusals));
        // To the minute, so that the report changes once a minute at most.
        let last_at = self.heard.lock().last_at.map(|at| at.timestamp());
        let minute = last_at.and_then(|at| DateTime::from_timestamp(at - at.rem_euclid(60), 0));
        if let Some(minute) = minute {
            report.insert("lastReceivedAt".to_string(), json!(written(minute)));
        }
        report
    }

    /// Takes a datagram and returns the answer to it, if it wants one: the acknowledgement of an
    /// inform, or the Report of an SNMPv3 message that is refused.
    pub fn ingest_datagram(&self, datagram: &[u8], peer: SocketAddr) -> Option<Vec<u8>> {
        let now = Utc::now();
        if is_snmp_v3(datagram) {
            return self.ingest_v3(datagram, peer, now);
        }
        match read_community_message(datagram) {
            Ok((message, answer)) => {
                let notification = Notification {
                    message,
                    engine_id: None,
                    signed_by: None,
                };
                let is_taken = self.take(notification, peer.ip(), now);
                answer.filter(|_| is_taken)
            }
            Err(why) => {
                let sender = normalize_source_ip(peer.ip());
                tracing::debug!("SNMP datagram from {sender} ignored: {why}");
                None
            }
        }
    }

    fn ingest_v3(&self, datagram: &[u8], peer: SocketAddr, now: DateTime<Utc>) -> Option<Vec<u8>> {
        let admission = self.v3_limiter.take_for(peer.ip(), || false);
        if let Some(before) = admission.dropped_before {
            tracing::warn!(
                "SNMP trap receiver dropped {} SNMPv3 datagrams in one second, past {MAX_V3_DATAGRAMS_A_SECOND} a second. {}",
                before.dropped,
                before.who_took_most()
            );
        }
        if !admission.allowed {
            return None;
        }
        let engine_id = self.engine_id();
        let judged = self
            .v3
            .lock()
            .judge(engine_id, datagram, peer.ip().to_canonical(), now);
        let sender = normalize_source_ip(peer.ip());
        match judged.outcome {
            Outcome::Taken(notification) => {
                if !self.take(*notification, peer.ip(), now) {
                    return None;
                }
            }
            Outcome::Refused {
                reason,
                user_name,
                is_first: true,
            } => tracing::warn!(
                "Refused an SNMPv3 trap from {sender} (user \"{user_name}\"): {reason}. Further ones like it are counted on this probe's page in OneUptime."
            ),
            Outcome::Refused {
                reason, user_name, ..
            } => {
                tracing::debug!("Refused an SNMPv3 trap from {sender} (user \"{user_name}\"): {reason}.");
            }
            Outcome::Asked => {
                tracing::debug!("{sender} asked for the probe's SNMP engine ID, boots and time");
            }
            Outcome::Ignored(why) => {
                tracing::debug!("SNMPv3 datagram from {sender} ignored: {why}");
            }
        }
        judged.answer
    }

    /// Holds a trap for the next forward, unless it is an inform that was sent again. False when
    /// the probe's limit a minute is spent and it is dropped: an inform is then not acknowledged,
    /// so that the device sends it again.
    fn take(&self, notification: Notification, sender: IpAddr, now: DateTime<Utc>) -> bool {
        self.heard.lock().last_at = Some(now);
        let request_id = notification.message.request_id;
        let Some(mut trap) = trap_of(notification, normalize_source_ip(sender), now) else {
            tracing::debug!(
                "An SNMP message does not say which trap it is, so it is not forwarded"
            );
            return true;
        };
        let inform = (trap.is_inform == Some(true)).then(|| {
            let sent_as = trap.security_name.as_deref().or(trap.community.as_deref());
            let sender = [
                &trap.source_ip_address,
                &trap.snmp_version,
                sent_as.unwrap_or(""),
            ];
            Inform::of(sender, request_id, &trap.varbinds)
        });
        let is_known = |inform| self.heard.lock().informs.is_known(inform, now);
        if inform.as_ref().is_some_and(is_known) {
            return true;
        }
        let admission = self.limiter.take_for(sender, || false);
        if let Some(before) = admission.dropped_before {
            tracing::warn!(
                "SNMP trap receiver dropped {} traps in the last minute (rate limit: {}/min). {}",
                before.dropped,
                self.limiter.limit(),
                before.who_took_most()
            );
        }
        if !admission.allowed {
            return false;
        }
        if let Some(inform) = inform {
            self.heard.lock().informs.remember(&inform, now);
        }
        let (waiting, drops) = {
            let mut waiting = self.waiting.lock();
            trap.received_at = self.times.next(now);
            waiting.push(trap);
            (waiting.len(), waiting.drops_to_say("traps"))
        };
        if let Some(drops) = drops {
            tracing::warn!("SNMP trap receiver: {drops}");
        }
        if waiting >= self.flush_batch_size {
            self.batch_is_full.notify_one();
        }
        true
    }

    /// Sends OneUptime the traps that wait, as [`Forwarder::forward`] does: what it cannot take
    /// now waits on.
    pub async fn flush(&self) -> Result<usize, String> {
        self.forwarder.forward(self).await
    }

    /// Whether OneUptime is sent one trap at a time, for it has no batch route.
    fn sends_one_at_a_time(&self) -> bool {
        let until = *self.one_at_a_time_until.lock();
        until.is_some_and(|until| Instant::now() < until)
    }

    /// Runs the UDP listener and periodic flush loop until `shutdown` fires.
    #[cfg(test)]
    pub async fn run_on_socket(
        self,
        socket: UdpSocket,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        self.run_on_sockets(vec![socket], flush_interval, shutdown)
            .await;
    }

    /// Runs the receiver on `sockets` (a port's IPv4 and IPv6 sockets) and a periodic flush beside
    /// it, until `shutdown` fires. A message is answered on the socket it came in on.
    pub async fn run_on_sockets(
        self,
        sockets: Vec<UdpSocket>,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        let receive = self.receive(&sockets, shutdown);
        receive_and_forward(receive, flush_interval, &self.batch_is_full, || async {
            // What goes wrong is logged there.
            let _ = self.flush().await;
            !self.forwarder.is_away()
        })
        .await;
        self.forwarder.say_lost_at_the_end(&self);
    }

    /// Takes what comes in until `shutdown` fires. After the start, SNMPv3 datagrams wait for the
    /// users that OneUptime names, for without them they would all be refused.
    async fn receive(&self, sockets: &[UdpSocket], shutdown: ShutdownSignal) {
        let mut datagram = vec![0u8; 65_535];
        let mut waiting: Option<Vec<(&UdpSocket, Vec<u8>, SocketAddr)>> = Some(Vec::new());
        let mut shutdown = pin!(shutdown.wait());
        let mut users_are_known = pin!(self.users_are_known());
        loop {
            tokio::select! {
                () = &mut shutdown => return,
                () = &mut users_are_known, if waiting.is_some() => {
                    for (socket, datagram, peer) in waiting.take().into_iter().flatten() {
                        self.answer(socket, &datagram, peer).await;
                    }
                }
                (index, received) = recv_from_any(sockets, &mut datagram) => {
                    let (Some(socket), Ok((length, peer))) = (sockets.get(index), received) else {
                        continue;
                    };
                    let datagram = &datagram[..length];
                    match &mut waiting {
                        Some(waiting) if is_snmp_v3(datagram) => {
                            if waiting.len() < MAX_DATAGRAMS_WAITING_FOR_USERS {
                                waiting.push((socket, datagram.to_vec(), peer));
                            }
                        }
                        _ => self.answer(socket, datagram, peer).await,
                    }
                }
            }
        }
    }

    /// Waits until OneUptime has named the SNMPv3 users, a minute at most once it is there: before
    /// that nobody could name them.
    async fn users_are_known(&self) {
        let mut users_known = self.users_known.subscribe();
        let given_up = async {
            while self.client.last_taken_at().is_none() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            tokio::time::sleep(USERS_AWAITED_FOR).await;
        };
        tokio::select! {
            _ = users_known.wait_for(|known| *known) => {}
            () = given_up => tracing::debug!("OneUptime has not named the SNMPv3 trap users yet"),
        }
    }

    async fn answer(&self, socket: &UdpSocket, datagram: &[u8], peer: SocketAddr) {
        let take = || self.ingest_datagram(datagram, peer);
        if let Some(answer) = take_one("An SNMP message", peer, take).await.flatten() {
            if let Err(error) = socket.send_to(&answer, peer).await {
                tracing::debug!("Could not answer the SNMP message from {peer}: {error}");
            }
        }
    }
}

impl Forwards for SnmpTrapReceiver {
    type Item = SnmpTrap;

    fn next_batch(&self) -> Vec<SnmpTrap> {
        let most = if self.sends_one_at_a_time() {
            1
        } else {
            self.flush_batch_size
        };
        self.waiting.lock().take(most)
    }

    async fn send(&self, batch: &[SnmpTrap]) -> Result<Sent, ForwardFailure> {
        if let ([trap], true) = (batch, self.sends_one_at_a_time()) {
            forward_with_retries(|| self.client.send_snmp_trap(trap)).await?;
            return Ok(Sent::Whole);
        }
        match forward_with_retries(|| self.client.send_snmp_trap_batch_route(batch)).await? {
            SnmpTrapBatchAnswer::Taken => Ok(Sent::Whole),
            SnmpTrapBatchAnswer::NoBatchRoute => {
                let until = Instant::now() + BATCH_ROUTE_ASKED_AGAIN_AFTER;
                *self.one_at_a_time_until.lock() = Some(until);
                Ok(Sent::OneAtATime)
            }
        }
    }

    fn lost(&self, batch: &[SnmpTrap], failure: &ForwardFailure) -> String {
        let what = match batch {
            [trap] if self.sends_one_at_a_time() => {
                format!("the trap {} from {}", trap.trap_oid, trap.source_ip_address)
            }
            _ => format!("a batch of {} trap(s)", batch.len()),
        };
        format!("SNMP trap forward failed: OneUptime did not record {what}: {failure}.")
    }

    fn last_taken_at(&self) -> Option<Instant> {
        self.client.last_taken_at()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::snmp::{
        decode_snmp_message_with_priv, decode_snmp_v3_envelope, encode_snmp_v1_trap,
        encode_snmp_v1_v2c_message, encode_snmp_v3_message, encode_snmp_v3_priv_pdu_message,
        localize_snmp_v3_key, localize_snmp_v3_priv_key, open_snmp_v3_scoped_pdu,
        parse_snmp_v3_auth_protocol, parse_snmp_v3_priv_protocol, verify_snmp_v3_hmac, SnmpError,
        SnmpV1TrapPdu, SnmpV3AuthProtocol, SnmpV3Envelope, SnmpV3Pdu, SnmpV3PrivProtocol,
        SnmpV3SecurityContext, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
    };
    use crate::receivers::snmp_v3::parse_v3_users_from_receiver_response;
    use crate::receivers::{bind_udp, ListenAddresses};
    use crate::test_support::{
        joined, probe_client, serve, spawn_changing_collector, spawn_ingest_collector, wait_until,
    };
    use crate::wire::SnmpSecurityLevel;
    use axum::http::StatusCode;
    use ou_runtime::ShutdownController;
    use serde_json::json;
    use std::collections::HashMap;
    use std::net::Ipv4Addr;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const TRAP_BATCH_ROUTE: &str = "/probe-ingest/probe/snmp-trap/batch";
    const ENGINE_ID: [u8; 5] = [0x80, 0x00, 0x1f, 0x88, 0x01];
    /// The engine ID of the probe in these tests.
    const PROBE_ENGINE_ID: [u8; 6] = [0x80, 0x00, 0x1f, 0x88, 0x04, 0x70];

    /// What a new receiver took of one datagram, and what it answered.
    struct Taken {
        trap: SnmpTrap,
        inform_ack_packet: Option<Vec<u8>>,
    }

    /// Gives one datagram to a new receiver. The error names the reason of a refusal.
    fn parse_trap_datagram(
        datagram: &[u8],
        source_ip: &str,
        v3_users: &HashMap<String, Vec<SnmpV3TrapUser>>,
    ) -> Result<Taken, Box<dyn std::error::Error>> {
        let receiver = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 10)
            .with_engine_id(Some(hex::encode(PROBE_ENGINE_ID)));
        receiver.set_v3_users(v3_users.values().flatten().cloned().collect());
        let peer = SocketAddr::new(source_ip.parse()?, 162);
        let answer = receiver.ingest_datagram(datagram, peer);
        let trap = receiver.waiting.lock().take(1).pop();
        let refusal = &receiver.report()["refusals"][0]["reason"];
        Ok(Taken {
            trap: trap.ok_or_else(|| refusal.as_str().unwrap_or("ignored").to_string())?,
            inform_ack_packet: answer,
        })
    }

    fn v2c_inform(request_id: i64) -> Result<Vec<u8>, SnmpError> {
        encode_snmp_v1_v2c_message(
            SnmpVersion::V2c,
            "public",
            PDU_INFORM_REQUEST,
            request_id,
            0,
            0,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.4".to_string()),
            }],
        )
    }

    fn v2c_trap(request_id: i64) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        Ok(encode_snmp_v1_v2c_message(
            SnmpVersion::V2c,
            "public",
            PDU_TRAP_V2,
            request_id,
            0,
            0,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.3".to_string()),
            }],
        )?)
    }

    /// Datagrams that net-snmp sent, and what the receiver of the Node probe made of them.
    const NET_SNMP_TRAPS: &str = include_str!("../../tests/fixtures/net_snmp_traps.json");

    /// Issue #17354: a text that ended in a null, or had a letter outside ASCII, came as hex.
    #[test]
    fn a_trap_carries_the_texts_and_the_numbers_the_device_sent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sent: Vec<Value> = serde_json::from_str(NET_SNMP_TRAPS)?;
        assert!(!sent.is_empty());
        for expected in sent {
            let datagram = hex::decode(expected["datagram"].as_str().unwrap_or_default())?;
            let trap = parse_trap_datagram(&datagram, "192.0.2.10", &HashMap::new())?.trap;
            let name = &expected["name"];
            let value = trap.varbinds.last().map(|varbind| varbind.value.as_str());
            assert_eq!(json!(value), expected["value"], "{name}");
            assert_eq!(trap.trap_oid, expected["trapOid"], "{name}");
            assert_eq!(trap.snmp_version, expected["version"], "{name}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn snmp_trap_receiver_parses_v1_v2c_inform_v3_and_batches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // V1 generic & enterprise OID mappings
        assert_eq!(
            map_v1_trap_oid("1.3.6.1.4.1.9", 0, 0),
            "1.3.6.1.6.3.1.1.5.1"
        );
        assert_eq!(
            map_v1_trap_oid("1.3.6.1.4.1.9", 1, 0),
            "1.3.6.1.6.3.1.1.5.2"
        );
        assert_eq!(
            map_v1_trap_oid("1.3.6.1.4.1.9", 2, 0),
            "1.3.6.1.6.3.1.1.5.3"
        );
        assert_eq!(
            map_v1_trap_oid("1.3.6.1.4.1.9", 3, 0),
            "1.3.6.1.6.3.1.1.5.4"
        );
        assert_eq!(
            map_v1_trap_oid("1.3.6.1.4.1.9", 4, 0),
            "1.3.6.1.6.3.1.1.5.5"
        );
        assert_eq!(
            map_v1_trap_oid("1.3.6.1.4.1.9", 5, 0),
            "1.3.6.1.6.3.1.1.5.6"
        );
        assert_eq!(
            map_v1_trap_oid("1.3.6.1.4.1.9", 6, 42),
            "1.3.6.1.4.1.9.0.42"
        );

        let (base_url, received) =
            spawn_ingest_collector(TRAP_BATCH_ROUTE, "snmpTraps", StatusCode::OK).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        receiver.set_v3_users(vec![SnmpV3TrapUser {
            user_name: "trapuser".to_string(),
            security_level: SnmpSecurityLevel::AuthNoPriv,
            auth: Some((SnmpV3AuthProtocol::Sha1, "trap-auth-secret".to_string())),
            priv_config: None,
            addresses: Vec::new(),
            signed_by: Some(json!({ "projectIds": ["proj-1"] })),
        }]);

        let udp = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_addr = udp.local_addr()?;
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let recv_clone = receiver.clone();
        let task = tokio::spawn(async move {
            recv_clone
                .run_on_socket(udp, Duration::from_millis(40), sig)
                .await;
        });

        let sender = UdpSocket::bind("127.0.0.1:0").await?;

        // 1. Send SNMPv1 linkDown trap
        let v1_pkt = encode_snmp_v1_trap(
            "public",
            &SnmpV1TrapPdu {
                enterprise: "1.3.6.1.4.1.9".to_string(),
                agent_addr: Ipv4Addr::new(10, 1, 2, 3),
                generic_trap: 2,
                specific_trap: 0,
                timestamp: 500,
                varbinds: vec![SnmpVarbind {
                    oid: "1.3.6.1.2.1.2.2.1.1.1".to_string(),
                    value: SnmpValue::Integer(1),
                }],
            },
        )?;
        sender.send_to(&v1_pkt, udp_addr).await?;

        // 2. Send SNMPv2c InformRequest and verify GetResponse ACK!
        let v2_inform = encode_snmp_v1_v2c_message(
            SnmpVersion::V2c,
            "public",
            PDU_INFORM_REQUEST,
            77,
            0,
            0,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.4".to_string()),
            }],
        )?;
        sender.send_to(&v2_inform, udp_addr).await?;
        let mut ack_buf = [0u8; 512];
        let (ack_len, _) =
            tokio::time::timeout(Duration::from_secs(2), sender.recv_from(&mut ack_buf)).await??;
        let ack_msg = decode_snmp_message(&ack_buf[..ack_len])?;
        assert_eq!(ack_msg.pdu_tag, PDU_GET_RESPONSE);
        assert_eq!(ack_msg.request_id, 77);

        // 3. Send authenticated SNMPv3 Trap (SHA-1) + unauthenticated tampered v3 trap (rejected)
        let eng = [0x80, 0x00, 0x1f, 0x88, 0x01];
        let key = localize_snmp_v3_key("trap-auth-secret", &eng, SnmpV3AuthProtocol::Sha1);
        let v3_trap = encode_snmp_v3_message(
            5,
            SnmpV3SecurityContext {
                engine_id: &eng,
                engine_boots: 1,
                engine_time: 100,
                user_name: "trapuser",
                context_name: "VF:10",
                auth: Some((SnmpV3AuthProtocol::Sha1, &key)),
                privacy: None,
            },
            PDU_TRAP_V2,
            88,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.1".to_string()),
            }],
        )?;
        sender.send_to(&v3_trap, udp_addr).await?;

        let mut bad_v3 = v3_trap.clone();
        let last = bad_v3.len() - 1;
        bad_v3[last] ^= 0xff;
        sender.send_to(&bad_v3, udp_addr).await?;

        tokio::time::sleep(Duration::from_millis(120)).await;
        let gate = ou_runtime::StartupGate::new("OneUptime", "done");
        shutdown.trigger(&gate);
        joined(task).await?;

        let got = received.lock().clone();
        assert_eq!(got.len(), 3, "expected v1 + v2c inform + valid v3 traps");
        assert_eq!(got[0]["trapOid"], json!("1.3.6.1.6.3.1.1.5.3"));
        assert_eq!(got[1]["isInform"], json!(true));
        assert_eq!(got[2]["securityName"], json!("trapuser"));
        assert_eq!(got[2]["contextName"], json!("VF:10"));

        // Edge cases: non-trap PDU rejected, v3 unknown user / downgrade / missing auth key / noAuthNoPriv allowed / rate limit & buffer cap
        let get_pkt = encode_snmp_v1_v2c_message(
            SnmpVersion::V2c,
            "public",
            crate::monitors::snmp::PDU_GET_REQUEST,
            1,
            0,
            0,
            &[],
        )?;
        assert!(parse_trap_datagram(&get_pkt, "10.0.0.1", &HashMap::new()).is_err());

        let v3_noauth_pkt = encode_snmp_v3_message(
            9,
            SnmpV3SecurityContext {
                engine_id: &eng,
                engine_boots: 1,
                engine_time: 100,
                user_name: "trapuser",
                context_name: "",
                auth: None,
                privacy: None,
            },
            PDU_TRAP_V2,
            99,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.1".to_string()),
            }],
        )?;
        let v3_empty_vb = encode_snmp_v3_message(
            10,
            SnmpV3SecurityContext {
                engine_id: &eng,
                engine_boots: 1,
                engine_time: 100,
                user_name: "trapuser",
                context_name: "",
                auth: None,
                privacy: None,
            },
            PDU_TRAP_V2,
            100,
            &[],
        )?;
        let mut users = HashMap::new();
        // Unknown user
        assert!(parse_trap_datagram(&v3_noauth_pkt, "10.0.0.1", &users).is_err());
        // Downgrade rejected when user requires AuthNoPriv
        users.insert(
            "trapuser".to_string(),
            vec![SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::AuthNoPriv,
                auth: None,
                priv_config: None,
                addresses: Vec::new(),
                signed_by: None,
            }],
        );
        assert!(parse_trap_datagram(&v3_noauth_pkt, "10.0.0.1", &users).is_err());
        // Auth packet when user has no auth key configured
        assert!(parse_trap_datagram(&v3_trap, "10.0.0.1", &users).is_err());
        // Bad HMAC on valid user
        users.insert(
            "trapuser".to_string(),
            vec![SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::AuthNoPriv,
                auth: Some((SnmpV3AuthProtocol::Sha1, "wrong-secret".to_string())),
                priv_config: None,
                addresses: Vec::new(),
                signed_by: None,
            }],
        );
        assert!(parse_trap_datagram(&v3_trap, "10.0.0.1", &users).is_err());
        // NoAuthNoPriv user allowed cleanly
        users.insert(
            "trapuser".to_string(),
            vec![SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::NoAuthNoPriv,
                auth: None,
                priv_config: None,
                addresses: Vec::new(),
                signed_by: None,
            }],
        );
        assert!(parse_trap_datagram(&v3_noauth_pkt, "10.0.0.1", &users).is_ok());
        assert!(parse_trap_datagram(&v3_empty_vb, "10.0.0.1", &users).is_err());

        // A spent limit, and a queue that is full.
        let mut limited = SnmpTrapReceiver::new(probe_client(&base_url)?, 1);
        limited.waiting = Arc::new(Mutex::new(Waiting::new(1, bytes_of)));
        let _ = limited.ingest_datagram(&v1_pkt, "10.0.0.1:162".parse()?);
        assert_eq!(limited.buffered_count(), 1);
        let _ = limited.ingest_datagram(&v1_pkt, "10.0.0.1:162".parse()?);
        assert_eq!(limited.limiter.dropped_total(), 1);
        // Another device gets through, and the queue has room for one: the oldest goes.
        let _ = limited.ingest_datagram(&v1_pkt, "10.0.0.2:162".parse()?);
        let held = limited.waiting.lock().take(9);
        let from: Vec<&str> = held
            .iter()
            .map(|trap| trap.source_ip_address.as_str())
            .collect();
        assert_eq!(from, ["10.0.0.2"]);
        Ok(())
    }

    #[test]
    fn a_v3_trap_claiming_authentication_without_a_digest_is_rejected(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut pkt = encode_snmp_v3_message(
            9,
            SnmpV3SecurityContext {
                engine_id: &ENGINE_ID,
                engine_boots: 1,
                engine_time: 100,
                user_name: "trapuser",
                context_name: "",
                auth: None,
                privacy: None,
            },
            PDU_TRAP_V2,
            99,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.1".to_string()),
            }],
        )?;
        // Flip msgFlags from noAuthNoPriv|reportable (0x04) to authNoPriv (0x05)
        // while leaving msgAuthenticationParameters empty.
        let flags_at = pkt
            .windows(3)
            .position(|w| w == [0x04, 0x01, 0x04])
            .ok_or("msgFlags not found")?;
        pkt[flags_at + 2] = 0x05;
        let users = HashMap::from([(
            "trapuser".to_string(),
            vec![SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::AuthNoPriv,
                auth: Some((SnmpV3AuthProtocol::Sha1, "trap-auth-secret".to_string())),
                priv_config: None,
                addresses: Vec::new(),
                signed_by: None,
            }],
        )]);
        let refused = parse_trap_datagram(&pkt, "10.0.0.1", &users).err();
        let reason = refused.map(|reason| reason.to_string());
        assert_eq!(reason.as_deref(), Some("wrongDigest"));
        Ok(())
    }

    #[tokio::test]
    async fn flush_reports_a_rejected_upload() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _) =
            spawn_ingest_collector(TRAP_BATCH_ROUTE, "snmpTraps", StatusCode::BAD_REQUEST).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        assert!(receiver
            .ingest_datagram(&v2c_trap(1)?, "10.0.0.1:162".parse()?)
            .is_none());
        assert_eq!(receiver.buffered_count(), 1);
        let err = receiver.flush().await.err().ok_or("flush should fail")?;
        assert_eq!(
            err,
            "SNMP trap forward failed: OneUptime did not record a batch of 1 trap(s): OneUptime answered HTTP 400."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_full_batch_is_flushed_immediately_and_a_failed_receive_is_skipped(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(TRAP_BATCH_ROUTE, "snmpTraps", StatusCode::OK).await?;
        let mut receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        receiver.flush_batch_size = 2;
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let address = socket.local_addr()?;

        // A sender that is gone when it is answered: a socket that knows it alone is told, and
        // its next receive fails.
        let sender = UdpSocket::bind("127.0.0.1:0").await?;
        let sender_address = sender.local_addr()?;
        sender.send_to(&v2c_inform(1)?, address).await?;
        drop(sender);
        socket.connect(sender_address).await?;

        let shutdown = ShutdownController::new();
        let an_hour = Duration::from_secs(3600);
        let running = receiver
            .clone()
            .run_on_socket(socket, an_hour, shutdown.subscribe());
        let task = tokio::spawn(running);
        wait_until(&|| receiver.buffered_count() == 1).await?;
        assert!(received.lock().is_empty());

        let sender = UdpSocket::bind(sender_address).await?;
        sender.send_to(&v2c_trap(2)?, address).await?;
        wait_until(&|| received.lock().len() == 2).await?;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;
        Ok(())
    }

    #[test]
    fn snmp_v3_trap_auth_no_priv_sha512_and_auth_priv_des_aes_and_inform_ack(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let eng = [0x80, 0x00, 0x1f, 0x88, 0x01, 0xaa, 0xbb];
        let trap_vbs = vec![
            SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.3".to_string()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.1.7".to_string(),
                value: SnmpValue::Integer(7),
            },
        ];

        // 1. authNoPriv SHA-512 trap
        let sha512_key = localize_snmp_v3_key("sha512-trap-pass", &eng, SnmpV3AuthProtocol::Sha512);
        let sha512_pkt = encode_snmp_v3_message(
            11,
            SnmpV3SecurityContext {
                engine_id: &eng,
                engine_boots: 4,
                engine_time: 200,
                user_name: "sha512-user",
                context_name: "ctx-a",
                auth: Some((SnmpV3AuthProtocol::Sha512, &sha512_key)),
                privacy: None,
            },
            PDU_TRAP_V2,
            11,
            &trap_vbs,
        )?;
        let sha512_users = HashMap::from([(
            "sha512-user".to_string(),
            vec![SnmpV3TrapUser {
                user_name: "sha512-user".to_string(),
                security_level: SnmpSecurityLevel::AuthNoPriv,
                auth: Some((SnmpV3AuthProtocol::Sha512, "sha512-trap-pass".to_string())),
                priv_config: None,
                addresses: Vec::new(),
                signed_by: Some(json!({ "projectIds": ["proj-sha512"] })),
            }],
        )]);
        let parsed_sha512 = parse_trap_datagram(&sha512_pkt, "10.0.1.5", &sha512_users)?;
        assert_eq!(parsed_sha512.trap.trap_oid, "1.3.6.1.6.3.1.1.5.3");
        assert_eq!(
            parsed_sha512.trap.security_level,
            Some(SnmpSecurityLevel::AuthNoPriv)
        );
        assert_eq!(
            parsed_sha512.trap.signed_by,
            Some(json!({ "projectIds": ["proj-sha512"] }))
        );

        // 2. authPriv traps + InformRequests for DES-CBC, AES-128, and AES-256
        for (auth_alg, priv_alg) in [
            (SnmpV3AuthProtocol::Sha1, SnmpV3PrivProtocol::Des),
            (SnmpV3AuthProtocol::Sha512, SnmpV3PrivProtocol::Des),
            (SnmpV3AuthProtocol::Sha256, SnmpV3PrivProtocol::Aes128),
            (SnmpV3AuthProtocol::Sha512, SnmpV3PrivProtocol::Aes256),
        ] {
            let auth_key = localize_snmp_v3_key("auth-secret-xyz", &eng, auth_alg);
            let priv_key = localize_snmp_v3_priv_key("priv-secret-xyz", &eng, auth_alg, priv_alg);
            let salt = [0x00, 0x00, 0x00, 0x04, 0x10, 0x20, 0x30, 0x40];

            let trap_pkt = encode_snmp_v3_priv_pdu_message(
                42,
                SnmpV3SecurityContext {
                    engine_id: &eng,
                    engine_boots: 4,
                    engine_time: 250,
                    user_name: "priv-user",
                    context_name: "VF:128",
                    auth: Some((auth_alg, &auth_key)),
                    privacy: Some((priv_alg, &priv_key, salt)),
                },
                SnmpV3Pdu {
                    pdu_tag: PDU_TRAP_V2,
                    request_id: 42,
                    error_status_or_non_rep: 0,
                    error_index_or_max_rep: 0,
                    varbinds: &trap_vbs,
                },
            )?;
            let users = HashMap::from([(
                "priv-user".to_string(),
                vec![SnmpV3TrapUser {
                    user_name: "priv-user".to_string(),
                    security_level: SnmpSecurityLevel::AuthPriv,
                    auth: Some((auth_alg, "auth-secret-xyz".to_string())),
                    priv_config: Some((priv_alg, "priv-secret-xyz".to_string())),
                    addresses: Vec::new(),
                    signed_by: Some(json!({
                        "projectIds": ["proj-priv"],
                        "deviceIds": ["dev-1"]
                    })),
                }],
            )]);

            let parsed = parse_trap_datagram(&trap_pkt, "10.0.2.9", &users)?;
            assert_eq!(parsed.trap.trap_oid, "1.3.6.1.6.3.1.1.5.3");
            assert_eq!(
                parsed.trap.security_level,
                Some(SnmpSecurityLevel::AuthPriv)
            );
            assert_eq!(parsed.trap.context_name.as_deref(), Some("VF:128"));
            assert_eq!(parsed.trap.varbinds.len(), 2);
            assert_eq!(
                parsed.trap.signed_by,
                Some(json!({ "projectIds": ["proj-priv"], "deviceIds": ["dev-1"] }))
            );

            // InformRequest, signed for the engine of the probe -> must return authenticated +
            // encrypted GetResponse ACK!
            let auth_key = localize_snmp_v3_key("auth-secret-xyz", &PROBE_ENGINE_ID, auth_alg);
            let priv_key =
                localize_snmp_v3_priv_key("priv-secret-xyz", &PROBE_ENGINE_ID, auth_alg, priv_alg);
            let inform_pkt = encode_snmp_v3_priv_pdu_message(
                99,
                SnmpV3SecurityContext {
                    engine_id: &PROBE_ENGINE_ID,
                    engine_boots: 1,
                    engine_time: probe_engine_time(),
                    user_name: "priv-user",
                    context_name: "VF:128",
                    auth: Some((auth_alg, &auth_key)),
                    privacy: Some((priv_alg, &priv_key, salt)),
                },
                SnmpV3Pdu {
                    pdu_tag: PDU_INFORM_REQUEST,
                    request_id: 99,
                    error_status_or_non_rep: 0,
                    error_index_or_max_rep: 0,
                    varbinds: &trap_vbs,
                },
            )?;
            let parsed_inform = parse_trap_datagram(&inform_pkt, "10.0.2.9", &users)?;
            assert_eq!(parsed_inform.trap.is_inform, Some(true));
            let ack = parsed_inform
                .inform_ack_packet
                .ok_or("expected encrypted SNMPv3 Inform ACK")?;
            let ack_env = decode_snmp_v3_envelope(&ack)?;
            assert_eq!(ack_env.security_level, SnmpSecurityLevel::AuthPriv);
            assert!(verify_snmp_v3_hmac(
                &ack,
                &ack_env.auth_params,
                &auth_key,
                auth_alg
            ));
            let ack_msg = decode_snmp_message_with_priv(&ack, Some((priv_alg, &priv_key)))?;
            assert_eq!(ack_msg.pdu_tag, PDU_GET_RESPONSE);
            assert_eq!(ack_msg.request_id, 99);
            assert_eq!(ack_msg.varbinds.len(), 2);
        }

        // 3. Multi-user same username across devices/projects
        let eng_b = [0x80, 0x00, 0x01, 0x02, 0x02];
        let auth_b = localize_snmp_v3_key("pass-project-b", &eng_b, SnmpV3AuthProtocol::Sha256);
        let priv_b = localize_snmp_v3_priv_key(
            "priv-project-b",
            &eng_b,
            SnmpV3AuthProtocol::Sha256,
            SnmpV3PrivProtocol::Aes128,
        );
        let pkt_b = encode_snmp_v3_priv_pdu_message(
            55,
            SnmpV3SecurityContext {
                engine_id: &eng_b,
                engine_boots: 1,
                engine_time: 100,
                user_name: "shared-user",
                context_name: "",
                auth: Some((SnmpV3AuthProtocol::Sha256, &auth_b)),
                privacy: Some((
                    SnmpV3PrivProtocol::Aes128,
                    &priv_b,
                    [1, 2, 3, 4, 5, 6, 7, 8],
                )),
            },
            SnmpV3Pdu {
                pdu_tag: PDU_TRAP_V2,
                request_id: 55,
                error_status_or_non_rep: 0,
                error_index_or_max_rep: 0,
                varbinds: &trap_vbs,
            },
        )?;
        let multi_users = HashMap::from([(
            "shared-user".to_string(),
            vec![
                SnmpV3TrapUser {
                    user_name: "shared-user".to_string(),
                    security_level: SnmpSecurityLevel::AuthPriv,
                    auth: Some((SnmpV3AuthProtocol::Sha256, "pass-project-a".to_string())),
                    priv_config: Some((SnmpV3PrivProtocol::Aes128, "priv-project-a".to_string())),
                    addresses: Vec::new(),
                    signed_by: Some(json!({ "projectIds": ["proj-a"] })),
                },
                SnmpV3TrapUser {
                    user_name: "shared-user".to_string(),
                    security_level: SnmpSecurityLevel::AuthPriv,
                    auth: Some((SnmpV3AuthProtocol::Sha256, "pass-project-b".to_string())),
                    priv_config: Some((SnmpV3PrivProtocol::Aes128, "priv-project-b".to_string())),
                    addresses: Vec::new(),
                    signed_by: Some(json!({ "projectIds": ["proj-b"] })),
                },
            ],
        )]);
        let parsed_b = parse_trap_datagram(&pkt_b, "10.1.0.2", &multi_users)?;
        assert_eq!(
            parsed_b.trap.signed_by,
            Some(json!({ "projectIds": ["proj-b"] }))
        );
        let wire_val = serde_json::to_value(&parsed_b.trap)?;
        assert_eq!(wire_val["signedBy"], json!({ "projectIds": ["proj-b"] }));
        Ok(())
    }

    #[test]
    fn parse_v3_users_from_receiver_response_handles_server_format_and_multiple_same_username() {
        let body = json!({
            "probeId": "probe-1",
            "users": [
                {
                    "username": "netops",
                    "projectId": "proj-1",
                    "securityLevel": "authPriv",
                    "authProtocol": "SHA-512",
                    "authKey": "auth-1",
                    "privProtocol": "DES",
                    "privKey": "priv-1",
                    "engineId": "80001f8801020304",
                    "addresses": ["10.0.0.1", "2001:db8::1", "no address"]
                },
                {
                    "userName": "netops",
                    "securityLevel": "authPriv",
                    "authProtocol": "SHA256",
                    "authKey": "auth-2",
                    "privProtocol": "AES-256",
                    "privKey": "priv-2",
                    "signedBy": { "projectIds": ["proj-2"], "deviceIds": ["dev-2"] }
                },
                {
                    "username": "legacy-defaults",
                    "projectId": "proj-3",
                    "securityLevel": "authPriv",
                    "authKey": "auth-3",
                    "privKey": "priv-3"
                },
                // Invalid entries that must be skipped safely:
                {
                    "username": "bad-proto",
                    "securityLevel": "authNoPriv",
                    "authProtocol": "UNKNOWN-HASH",
                    "authKey": "k"
                },
                {
                    "username": "missing-priv-key",
                    "securityLevel": "authPriv",
                    "authProtocol": "SHA256",
                    "authKey": "k",
                    "privProtocol": "AES"
                }
            ]
        });

        let users = parse_v3_users_from_receiver_response(&body);
        assert_eq!(users.len(), 3);
        assert_eq!(users[0].user_name, "netops");
        assert_eq!(
            users[0].auth,
            Some((SnmpV3AuthProtocol::Sha512, "auth-1".to_string()))
        );
        assert_eq!(
            users[0].priv_config,
            Some((SnmpV3PrivProtocol::Des, "priv-1".to_string()))
        );
        assert_eq!(
            users[0].signed_by,
            Some(json!({ "projectIds": ["proj-1"] }))
        );
        let addresses: Vec<String> = users[0].addresses.iter().map(IpAddr::to_string).collect();
        assert_eq!(addresses, ["10.0.0.1", "2001:db8::1"]);

        assert_eq!(users[1].user_name, "netops");
        assert!(users[1].addresses.is_empty());
        assert_eq!(
            users[1].priv_config,
            Some((SnmpV3PrivProtocol::Aes256, "priv-2".to_string()))
        );
        assert_eq!(
            users[1].signed_by,
            Some(json!({ "projectIds": ["proj-2"], "deviceIds": ["dev-2"] }))
        );

        assert_eq!(users[2].user_name, "legacy-defaults");
        assert_eq!(
            users[2].auth,
            Some((SnmpV3AuthProtocol::Md5, "auth-3".to_string()))
        );
        assert_eq!(
            users[2].priv_config,
            Some((SnmpV3PrivProtocol::Des, "priv-3".to_string()))
        );
    }

    /// A linkDown trap, signed and encrypted by the engine `engine_id` with the keys of "netops".
    fn trap_of_netops(engine_id: &[u8]) -> Result<Vec<u8>, SnmpError> {
        let (auth, privacy) = (SnmpV3AuthProtocol::Sha256, SnmpV3PrivProtocol::Aes128);
        let auth_key = localize_snmp_v3_key("netops-auth", engine_id, auth);
        let priv_key = localize_snmp_v3_priv_key("netops-priv", engine_id, auth, privacy);
        encode_snmp_v3_priv_pdu_message(
            7,
            SnmpV3SecurityContext {
                engine_id,
                engine_boots: 1,
                engine_time: 100,
                user_name: "netops",
                context_name: "",
                auth: Some((auth, &auth_key)),
                privacy: Some((privacy, &priv_key, [1, 2, 3, 4, 5, 6, 7, 8])),
            },
            SnmpV3Pdu {
                pdu_tag: PDU_TRAP_V2,
                request_id: 7,
                error_status_or_non_rep: 0,
                error_index_or_max_rep: 0,
                varbinds: &[SnmpVarbind {
                    oid: SNMP_TRAP_OID_VARBIND.to_string(),
                    value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.3".to_string()),
                }],
            },
        )
    }

    fn user_of_netops(auth_key: &str, project: &str, more: Value) -> Value {
        let mut user = json!({
            "username": "netops",
            "projectId": project,
            "securityLevel": "authPriv",
            "authProtocol": "SHA256",
            "authKey": auth_key,
            "privProtocol": "AES",
            "privKey": "netops-priv",
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            user[key] = value.clone();
        }
        user
    }

    fn users_by_name(users: Vec<Value>) -> HashMap<String, Vec<SnmpV3TrapUser>> {
        let users = parse_v3_users_from_receiver_response(&json!({ "users": users }));
        HashMap::from([("netops".to_string(), users)])
    }

    /// Issue #17351: a device that was replaced signs with the same keys and has another engine
    /// ID than the one that the first Rust servers send with its user.
    #[test]
    fn a_trap_is_taken_for_its_keys_whichever_engine_sent_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let replaced = [0x80, 0x00, 0x1f, 0x88, 0x04, 0x6e, 0x65, 0x77];
        let engine_before = json!({ "engineId": "80001f88046f6c64" });
        let users = users_by_name(vec![user_of_netops("netops-auth", "proj-1", engine_before)]);
        let taken = parse_trap_datagram(&trap_of_netops(&replaced)?, "192.0.2.10", &users)?.trap;
        assert_eq!(taken.trap_oid, "1.3.6.1.6.3.1.1.5.3");
        assert_eq!(taken.engine_id.as_deref(), Some("80001F88046E6577"));
        assert_eq!(taken.signed_by, Some(json!({ "projectIds": ["proj-1"] })));
        Ok(())
    }

    /// Issue #17351: the first Rust servers name a login once for each engine ID of its devices.
    /// A trap signed with it may be of any of them, not of the first.
    #[test]
    fn a_login_named_once_for_each_device_is_held_by_all_of_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let entry = |engine_id: &str, holders: Value| {
            let more = json!({ "engineId": engine_id, "signedBy": holders });
            user_of_netops("netops-auth", "proj-1", more)
        };
        let of_one = json!({ "projectIds": ["proj-1"], "deviceIds": ["device-1"] });
        let of_two = json!({ "projectIds": ["proj-1"], "deviceIds": ["device-2"] });
        let of_a_site = json!({ "projectIds": ["proj-2"], "siteIds": ["site-1"] });
        let mut entries = vec![entry("80001f8801", of_one), entry("80001f8802", of_two)];
        for held_by in [
            json!({ "projectIds": ["proj-1"], "deviceIds": ["device-1", "device-2"] }),
            json!({ "projectIds": ["proj-1", "proj-2"] }),
        ] {
            let users = users_by_name(entries.clone());
            assert_eq!(users["netops"].len(), 1);
            let trap = trap_of_netops(&[0x80, 0x00, 0x1f, 0x88, 0x02])?;
            let taken = parse_trap_datagram(&trap, "192.0.2.10", &users)?.trap;
            assert_eq!(taken.signed_by, Some(held_by));
            entries.push(entry("80001f8803", of_a_site.clone()));
        }
        Ok(())
    }

    /// Many projects may name their user alike, and a trap is tried with some of them only: with
    /// those of its sender first.
    #[test]
    fn a_trap_is_tried_first_with_the_users_of_its_sender() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut users: Vec<Value> = (0..64)
            .map(|other| {
                let addresses = json!({ "addresses": ["198.51.100.7"] });
                user_of_netops(&format!("another-auth-{other}"), "proj-other", addresses)
            })
            .collect();
        let of_sender = json!({ "addresses": ["198.51.100.9", "192.0.2.10"] });
        users.push(user_of_netops("netops-auth", "proj-1", of_sender));
        let engine_id = [0x80, 0x00, 0x1f, 0x88, 0x04, 0x6e, 0x65, 0x77];
        let trap = trap_of_netops(&engine_id)?;
        let taken = parse_trap_datagram(&trap, "192.0.2.10", &users_by_name(users))?.trap;
        assert_eq!(taken.signed_by, Some(json!({ "projectIds": ["proj-1"] })));
        Ok(())
    }

    /// The time of the probe's SNMP engine: seconds since 2020.
    fn probe_engine_time() -> i64 {
        Utc::now().timestamp() - 1_577_836_800
    }

    /// Issue #17352: what net-snmp's client sent to the Node probe (18.8.0), what that made of
    /// each message and what it answered. The client was satisfied with every answer to an inform
    /// that is taken, and said the reason of every other.
    const NET_SNMP_V3_EXCHANGE: &str =
        include_str!("../../tests/fixtures/net_snmp_v3_exchange.json");

    /// The content of an answer, decrypted with the keys of `user` and with its digest checked.
    fn opened(
        answer: &[u8],
        user: &Value,
        engine_id: &[u8],
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let text = |field: &str| user[field].as_str().unwrap_or_default();
        let envelope = decode_snmp_v3_envelope(answer)?;
        let auth = parse_snmp_v3_auth_protocol(text("authProtocol"))?;
        let cipher = parse_snmp_v3_priv_protocol(text("privProtocol"))?;
        let auth_key = localize_snmp_v3_key(text("authKey"), engine_id, auth);
        assert!(verify_snmp_v3_hmac(
            answer,
            &envelope.auth_params,
            &auth_key,
            auth
        ));
        let priv_key = localize_snmp_v3_priv_key(text("privKey"), engine_id, auth, cipher);
        let mut content = format!(
            "{} {} {} {} {} ",
            envelope.msg_id,
            envelope.flags,
            envelope.engine_boots,
            envelope.engine_time,
            envelope.user_name
        )
        .into_bytes();
        content.extend_from_slice(&envelope.engine_id);
        if cipher == SnmpV3PrivProtocol::Des {
            // The first half of the salt is the probe's boots.
            content.extend_from_slice(&envelope.priv_params[..4]);
        }
        let scoped_pdu = open_snmp_v3_scoped_pdu(&envelope, Some((cipher, &priv_key)))?;
        content.extend_from_slice(&scoped_pdu);
        Ok(content)
    }

    #[test]
    fn net_snmp_is_answered_as_the_node_probe_answered_it() -> TestResult {
        let exchange: Value = serde_json::from_str(NET_SNMP_V3_EXCHANGE)?;
        let start: DateTime<Utc> = exchange["start"].as_str().unwrap_or_default().parse()?;
        let engine_id = hex::decode(exchange["engineId"].as_str().unwrap_or_default())?;
        let from: IpAddr = exchange["from"].as_str().unwrap_or_default().parse()?;
        let mut v3 = SnmpV3::default();
        v3.replace_users(parse_v3_users_from_receiver_response(&exchange));

        for step in exchange["steps"].as_array().into_iter().flatten() {
            let name = &step["name"];
            let at = start + chrono::TimeDelta::seconds(step["after"].as_i64().unwrap_or(0));
            if !step["refusals"].is_null() {
                assert_eq!(json!(v3.reported_refusals(at)), step["refusals"], "{name}");
                continue;
            }
            let datagram = hex::decode(step["datagram"].as_str().unwrap_or_default())?;
            let judged = v3.judge(&engine_id, &datagram, from, at);

            let (mut trap, kind, reason) = match judged.outcome {
                Outcome::Taken(notification) => {
                    let trap = trap_of(*notification, from.to_string(), at);
                    (serde_json::to_value(trap)?, Value::Null, Value::Null)
                }
                Outcome::Refused { reason, .. } => (Value::Null, json!("refused"), json!(reason)),
                Outcome::Asked => (Value::Null, json!("discovery"), Value::Null),
                Outcome::Ignored(_) => (Value::Null, json!("ignored"), Value::Null),
            };
            assert_eq!((&kind, &reason), (&step["kind"], &step["reason"]), "{name}");
            if let Some(trap) = trap.as_object_mut() {
                trap.remove("receivedAt");
                // The Node probe named it for a trap as well.
                trap.entry("isInform").or_insert(json!(false));
            }
            assert_eq!(trap, step["trap"], "{name}");

            let expected = step["answer"].as_str().map(hex::decode).transpose()?;
            let users = exchange["users"].as_array().into_iter().flatten();
            let mut encrypting = users.filter(|user| user["privKey"].is_string());
            match (&judged.answer, &expected) {
                (Some(answer), Some(expected)) if answer != expected => {
                    // Encrypted ones differ in their salt.
                    let sent_as = &step["trap"]["securityName"];
                    let user = encrypting.find(|user| &user["userName"] == sent_as);
                    let user = user.ok_or_else(|| format!("{name}: another answer"))?;
                    let (ours, nodes) = (
                        opened(answer, user, &engine_id)?,
                        opened(expected, user, &engine_id)?,
                    );
                    assert_eq!(hex::encode(ours), hex::encode(nodes), "{name}");
                }
                (answer, expected) => assert_eq!(answer, expected, "{name}"),
            }
        }
        Ok(())
    }

    /// Issue #17352, over a socket: a device asks for the probe's engine, signs an inform for it,
    /// loses the acknowledgement, and sends it again.
    #[tokio::test]
    async fn an_inform_sent_again_is_acknowledged_again_and_forwarded_once() -> TestResult {
        let (base_url, received) =
            spawn_ingest_collector(TRAP_BATCH_ROUTE, "snmpTraps", StatusCode::OK).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        let user = user_of_netops("netops-auth", "proj-1", json!({}));
        let users = parse_v3_users_from_receiver_response(&json!({ "users": [user] }));
        receiver.set_v3_users(users);
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let address = socket.local_addr()?;
        let shutdown = ShutdownController::new();
        let interval = Duration::from_millis(40);
        let running = receiver
            .clone()
            .run_on_socket(socket, interval, shutdown.subscribe());
        let task = tokio::spawn(running);

        let device = UdpSocket::bind("127.0.0.1:0").await?;
        let asked = async |message: &[u8]| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            device.send_to(message, address).await?;
            let mut answer = vec![0u8; 2048];
            let received = device.recv(&mut answer);
            let length = tokio::time::timeout(Duration::from_secs(20), received).await??;
            answer.truncate(length);
            Ok(answer)
        };
        let answer = asked(&v3_question()?).await?;
        let engine = decode_snmp_v3_envelope(&answer)?;
        assert_eq!(engine.engine_id.len(), 17);
        assert_eq!(engine.engine_boots, 1);
        let (inform, priv_key) = v3_inform(&engine, 2)?;
        for _ in 0..2 {
            let answer = asked(&inform).await?;
            let opened_with = Some((SnmpV3PrivProtocol::Aes128, &priv_key[..]));
            let answer = decode_snmp_message_with_priv(&answer, opened_with)?;
            assert_eq!((answer.pdu_tag, answer.request_id), (PDU_GET_RESPONSE, 2));
        }
        for _ in 0..2 {
            let answer = decode_snmp_message(&asked(&v2c_inform(3)?).await?)?;
            assert_eq!((answer.pdu_tag, answer.request_id), (PDU_GET_RESPONSE, 3));
        }
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;
        let forwarded = received.lock().clone();
        let versions: Vec<_> = forwarded.iter().map(|trap| &trap["snmpVersion"]).collect();
        assert_eq!(versions, [&json!("3"), &json!("2c")]);

        let report = receiver.report();
        assert_eq!(
            report["engineId"],
            json!(hex::encode_upper(&engine.engine_id))
        );
        assert_eq!(report["userCount"], json!(1));
        assert_eq!(report["refusals"], json!([]));
        let last: DateTime<Utc> = report["lastReceivedAt"]
            .as_str()
            .unwrap_or_default()
            .parse()?;
        assert_eq!(last.timestamp() % 60, 0);
        assert!(
            (0..120).contains(&(Utc::now() - last).num_seconds()),
            "{last}"
        );
        Ok(())
    }

    /// What a device asks before its first inform: the probe's engine ID, boots and time.
    fn v3_question() -> Result<Vec<u8>, SnmpError> {
        let security = SnmpV3SecurityContext {
            engine_id: &[],
            engine_boots: 0,
            engine_time: 0,
            user_name: "",
            context_name: "",
            auth: None,
            privacy: None,
        };
        encode_snmp_v3_message(1, security, 0xa0, 1, &[])
    }

    /// An inform that `user_of_netops` sends the probe that is `engine`, and the key that opens
    /// the answer.
    fn v3_inform(
        engine: &SnmpV3Envelope<'_>,
        request_id: i64,
    ) -> Result<(Vec<u8>, Vec<u8>), SnmpError> {
        let (auth, privacy) = (SnmpV3AuthProtocol::Sha256, SnmpV3PrivProtocol::Aes128);
        let auth_key = localize_snmp_v3_key("netops-auth", &engine.engine_id, auth);
        let priv_key = localize_snmp_v3_priv_key("netops-priv", &engine.engine_id, auth, privacy);
        let inform = encode_snmp_v3_priv_pdu_message(
            request_id,
            SnmpV3SecurityContext {
                engine_id: &engine.engine_id,
                engine_boots: engine.engine_boots,
                engine_time: engine.engine_time,
                user_name: "netops",
                context_name: "",
                auth: Some((auth, &auth_key)),
                privacy: Some((privacy, &priv_key, [1, 2, 3, 4, 5, 6, 7, 8])),
            },
            SnmpV3Pdu {
                pdu_tag: PDU_INFORM_REQUEST,
                request_id,
                error_status_or_non_rep: 0,
                error_index_or_max_rep: 0,
                varbinds: &[SnmpVarbind {
                    oid: SNMP_TRAP_OID_VARBIND.to_string(),
                    value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.3".to_string()),
                }],
            },
        )?;
        Ok((inform, priv_key))
    }

    /// Issue #17779: an inform that the limit dropped was acknowledged all the same, so the device
    /// believed that OneUptime had it and never sent it again.
    #[test]
    fn an_inform_past_the_limit_is_not_acknowledged_so_that_it_comes_again() -> TestResult {
        let mut receiver = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 1);
        let user = user_of_netops("netops-auth", "proj-1", json!({}));
        let users = parse_v3_users_from_receiver_response(&json!({ "users": [user] }));
        receiver.set_v3_users(users);
        let device: SocketAddr = "192.0.2.1:162".parse()?;
        let report = receiver.ingest_datagram(&v3_question()?, device);
        let report = report.ok_or("no report")?;
        let (v3, _) = v3_inform(&decode_snmp_v3_envelope(&report)?, 2)?;
        for (number, inform) in [v2c_inform(1)?, v3].iter().enumerate() {
            let is_acknowledged = |receiver: &SnmpTrapReceiver| {
                let answer = receiver.ingest_datagram(inform, device);
                answer.is_some()
            };
            receiver.limiter = Arc::new(RateLimiter::per_minute(1));
            assert!(receiver.ingest_datagram(&v2c_trap(9)?, device).is_none());
            assert!(!is_acknowledged(&receiver), "{number}");
            // A minute later there is room for it.
            receiver.limiter = Arc::new(RateLimiter::per_minute(1));
            assert!(is_acknowledged(&receiver), "{number}");
            // The copy of one that was taken is acknowledged whatever the limit.
            assert!(is_acknowledged(&receiver), "{number}");
            assert_eq!(receiver.buffered_count(), 2 * number + 2);
        }
        Ok(())
    }

    /// What a v2c inform carries comes back octet for octet, whether the probe can read it or not.
    #[test]
    fn the_acknowledgement_of_a_v2c_inform_has_what_the_inform_had() -> TestResult {
        // The community "gerät" in Latin-1, and a value of an unknown kind.
        let mut inform = v2c_inform(300)?;
        let at = inform.windows(6).position(|octets| octets == b"public");
        let at = at.ok_or("no community")?;
        inform[at..at + 6].copy_from_slice(b"ger\xe4t!");
        let kind = inform.windows(2).rposition(|octets| octets == [0x06, 0x09]);
        inform[kind.ok_or("no value")?] = 0x47;

        let receiver = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 10);
        let answer = receiver.ingest_datagram(&inform, "192.0.2.10:162".parse()?);
        let pdu = inform.iter().position(|octet| *octet == PDU_INFORM_REQUEST);
        let mut expected = inform.clone();
        expected[pdu.ok_or("no PDU")?] = PDU_GET_RESPONSE;
        assert_eq!(answer, Some(expected));
        Ok(())
    }

    /// At the start OneUptime has not named the SNMPv3 users yet: their traps wait for them.
    #[tokio::test]
    async fn snmpv3_traps_wait_for_the_first_users() -> TestResult {
        let receiver = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 100);
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let address = socket.local_addr()?;
        let shutdown = ShutdownController::new();
        let running =
            receiver
                .clone()
                .run_on_socket(socket, Duration::from_secs(3600), shutdown.subscribe());
        let _running = tokio::spawn(running);
        let sender = UdpSocket::bind("127.0.0.1:0").await?;
        sender
            .send_to(&trap_of_netops(&ENGINE_ID)?, address)
            .await?;
        // One of v2c does not wait.
        sender.send_to(&v2c_trap(1)?, address).await?;
        wait_until(&|| receiver.buffered_count() == 1).await?;
        assert_eq!(receiver.report()["refusals"], json!([]));

        let user = user_of_netops("netops-auth", "proj-1", json!({}));
        let users = parse_v3_users_from_receiver_response(&json!({ "users": [user] }));
        receiver.set_v3_users(users);
        wait_until(&|| receiver.buffered_count() == 2).await?;
        assert_eq!(receiver.report()["refusals"], json!([]));
        Ok(())
    }

    /// Without users for a minute, they are refused as they would be. The minute begins when
    /// OneUptime is there.
    #[tokio::test]
    async fn snmpv3_traps_wait_a_minute_for_the_first_users() -> TestResult {
        let (logs, _guard) = crate::test_support::capture_logs();
        let (base_url, _) =
            spawn_ingest_collector("/probe-ingest/alive", "", StatusCode::OK).await?;
        let client = probe_client(&base_url)?;
        let receiver = SnmpTrapReceiver::new(client.clone(), 100);
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let sender = UdpSocket::bind("127.0.0.1:0").await?;
        for _ in 0..2 {
            let trap = trap_of_netops(&ENGINE_ID)?;
            sender.send_to(&trap, socket.local_addr()?).await?;
        }
        let shutdown = ShutdownController::new();
        let running =
            receiver
                .clone()
                .run_on_socket(socket, Duration::from_secs(3600), shutdown.subscribe());
        let mut running = pin!(running);
        tokio::time::pause();
        let _ = tokio::time::timeout(Duration::from_secs(3600), &mut running).await;
        assert_eq!(receiver.report()["refusals"], json!([]));

        tokio::time::resume();
        client
            .post_authenticated_json("/alive", json!({}), false)
            .await?;
        tokio::time::pause();
        let _ = tokio::time::timeout(Duration::from_secs(62), &mut running).await;
        let refusals = receiver.report()["refusals"].clone();
        assert_eq!(refusals.as_array().map(Vec::len), Some(1));
        let refusal = [
            &refusals[0]["reason"],
            &refusals[0]["userName"],
            &refusals[0]["count"],
        ];
        assert_eq!(
            refusal,
            [&json!("unknownUser"), &json!("netops"), &json!(2)]
        );
        // Said once; the second is on the probe's page.
        let said = "Refused an SNMPv3 trap from 127.0.0.1 (user \"netops\"): unknownUser. Further ones like it are counted on this probe's page in OneUptime.";
        assert_eq!(logs.count(said), 1);
        Ok(())
    }

    /// OneUptime takes its time for a batch: informs are acknowledged meanwhile, and nothing that
    /// comes in is lost.
    #[tokio::test]
    async fn informs_are_acknowledged_while_oneuptime_is_slow() -> TestResult {
        let taken = Arc::new(Mutex::new(Vec::<Value>::new()));
        let answers = Arc::new(tokio::sync::Semaphore::new(0));
        let route = axum::routing::post({
            let (taken, answers) = (Arc::clone(&taken), Arc::clone(&answers));
            move |body: axum::Json<Value>| async move {
                let traps = body["snmpTraps"].as_array().cloned().unwrap_or_default();
                taken.lock().extend(traps);
                let _answered = answers.acquire().await;
                StatusCode::OK
            }
        });
        let oneuptime = serve(axum::Router::new().route(TRAP_BATCH_ROUTE, route)).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&format!("http://{oneuptime}"))?, 100);
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let address = socket.local_addr()?;
        let shutdown = ShutdownController::new();
        let running =
            receiver.run_on_socket(socket, Duration::from_millis(20), shutdown.subscribe());
        let task = tokio::spawn(running);

        let device = UdpSocket::bind("127.0.0.1:0").await?;
        device.send_to(&v2c_trap(1)?, address).await?;
        wait_until(&|| taken.lock().len() == 1).await?;
        for request_id in 2..5 {
            device.send_to(&v2c_inform(request_id)?, address).await?;
            let mut answer = [0u8; 512];
            let answered = device.recv(&mut answer);
            let length = tokio::time::timeout(Duration::from_secs(20), answered).await??;
            assert_eq!(
                decode_snmp_message(&answer[..length])?.request_id,
                request_id
            );
        }
        assert_eq!(taken.lock().len(), 1);

        // It answers, and the probe stops: what came in meanwhile is forwarded first.
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        answers.add_permits(10);
        joined(task).await?;
        assert_eq!(taken.lock().len(), 4);
        Ok(())
    }

    #[test]
    fn one_sender_may_take_the_whole_limit_and_a_full_queue_says_what_it_dropped(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (logs, _guard) = crate::test_support::capture_logs();
        let receiver = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 2);
        let switch: SocketAddr = "10.0.0.1:162".parse()?;
        let router: SocketAddr = "10.0.0.2:162".parse()?;
        receiver.ingest_datagram(&v2c_trap(1)?, switch);
        receiver.ingest_datagram(&v2c_trap(2)?, switch);
        receiver.ingest_datagram(&v2c_trap(3)?, switch);
        assert_eq!(receiver.buffered_count(), 2);
        assert_eq!(receiver.limiter.dropped_total(), 1);

        // Traps waiting for OneUptime: 2,000 at least, the limit a minute when it is more.
        assert_eq!(receiver.waiting.lock().most(), MAX_BUFFERED_SNMP_TRAPS);
        let busy = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 5000);
        assert_eq!(busy.waiting.lock().most(), 5000);
        // A queue OneUptime has not taken for minutes: its oldest go, and the log says so.
        let mut stuck = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 100);
        stuck.waiting = Arc::new(Mutex::new(Waiting::new(3, bytes_of)));
        for request_id in 0..4 {
            stuck.ingest_datagram(&v2c_trap(request_id)?, router);
        }
        assert_eq!(stuck.buffered_count(), 3);
        assert_eq!(
            logs.count(
                "SNMP trap receiver: too many traps waited for OneUptime, so the oldest 1 were dropped. This probe holds 3 at most, fewer when they are large."
            ),
            1
        );
        Ok(())
    }

    /// Issue #17705: a device sends a trap once. One that comes in while OneUptime is away, as
    /// during an update, is there once it is back, with the time it came.
    #[tokio::test]
    async fn traps_wait_for_a_oneuptime_that_is_away() -> TestResult {
        let answer = Arc::new(Mutex::new(StatusCode::SERVICE_UNAVAILABLE));
        let (base_url, taken) =
            spawn_changing_collector(TRAP_BATCH_ROUTE, "snmpTraps", Arc::clone(&answer)).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        receiver.ingest_datagram(&v2c_trap(1)?, "10.0.0.1:162".parse()?);
        let came_by = Utc::now();
        assert!(receiver.flush().await.is_err());
        receiver.ingest_datagram(&v2c_trap(2)?, "10.0.0.2:162".parse()?);
        assert_eq!(receiver.buffered_count(), 2);

        *answer.lock() = StatusCode::OK;
        assert_eq!(receiver.flush().await?, 2);
        assert_eq!(receiver.buffered_count(), 0);
        let taken: Vec<SnmpTrap> = serde_json::from_value(Value::Array(taken.lock().clone()))?;
        let senders = taken.iter().map(|trap| trap.source_ip_address.as_str());
        assert_eq!(senders.collect::<Vec<_>>(), ["10.0.0.1", "10.0.0.2"]);
        assert!(taken[0].received_at <= came_by);
        Ok(())
    }

    /// OneUptime is told the time in milliseconds, and orders a device's traps by it.
    #[tokio::test]
    async fn each_trap_of_a_burst_has_a_later_time_than_the_one_before() -> TestResult {
        let (base_url, taken) =
            spawn_ingest_collector(TRAP_BATCH_ROUTE, "snmpTraps", StatusCode::OK).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        let device: SocketAddr = "10.0.0.1:162".parse()?;
        for request_id in 1..=50 {
            receiver.ingest_datagram(&v2c_trap(request_id)?, device);
        }
        assert_eq!(receiver.flush().await?, 50);

        let taken = taken.lock().clone();
        let times: Vec<&str> = taken
            .iter()
            .filter_map(|trap| trap["receivedAt"].as_str())
            .collect();
        assert_eq!(times.len(), 50);
        assert!(
            times.is_sorted_by(|before, after| before < after),
            "{times:?}"
        );
        Ok(())
    }

    /// A trap that OneUptime may have goes again: told twice is better than not at all.
    #[tokio::test]
    async fn a_trap_that_oneuptime_may_have_is_kept() -> TestResult {
        let (base_url, _) =
            spawn_ingest_collector(TRAP_BATCH_ROUTE, "snmpTraps", StatusCode::GATEWAY_TIMEOUT)
                .await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        receiver.ingest_datagram(&v2c_trap(1)?, "10.0.0.1:162".parse()?);
        assert!(receiver.flush().await.is_err());
        assert_eq!(receiver.buffered_count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_oneuptime_without_the_batch_route_is_sent_each_trap_with_its_own_tries(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let singles = Arc::new(Mutex::new(Vec::<Value>::new()));
        let app = axum::Router::new()
            .route(
                TRAP_BATCH_ROUTE,
                axum::routing::post(|| async { StatusCode::NOT_FOUND }),
            )
            .route(
                "/probe-ingest/probe/snmp-trap",
                axum::routing::post({
                    let singles = Arc::clone(&singles);
                    move |body: axum::Json<Value>| {
                        let singles = Arc::clone(&singles);
                        async move {
                            let mut singles = singles.lock();
                            singles.push(body.0);
                            // The second trap is refused: the others still go.
                            if singles.len() == 2 {
                                StatusCode::BAD_REQUEST
                            } else {
                                StatusCode::OK
                            }
                        }
                    }
                }),
            );
        let addr = crate::test_support::serve(app).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&format!("http://{addr}"))?, 100);
        for request_id in 1..=3 {
            receiver.ingest_datagram(&v2c_trap(request_id)?, "10.0.0.1:162".parse()?);
        }
        let err = receiver.flush().await.err().ok_or("a trap was refused")?;
        assert!(
            err.contains("OneUptime did not record the trap 1.3.6.1.6.3.1.1.5.3 from 10.0.0.1"),
            "{err}"
        );
        assert_eq!(singles.lock().len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn a_trap_from_an_ipv6_sender_is_heard_beside_ipv4_ones(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(port) = crate::test_support::port_free_on_both_loopbacks() else {
            eprintln!("skipped: this host has no IPv6 loopback");
            return Ok(());
        };
        let (base_url, received) =
            spawn_ingest_collector(TRAP_BATCH_ROUTE, "snmpTraps", StatusCode::OK).await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        let (sockets, _) = bind_udp(ListenAddresses::of("0.0.0.0", port)?).await?;
        assert_eq!(sockets.len(), 2);
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_on_sockets(sockets, Duration::from_millis(40), sig)
                .await;
        });

        UdpSocket::bind("127.0.0.1:0")
            .await?
            .send_to(&v2c_trap(1)?, ("127.0.0.1", port))
            .await?;
        let ipv6_sender = UdpSocket::bind("[::1]:0").await?;
        ipv6_sender.send_to(&v2c_trap(2)?, ("::1", port)).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;

        let mut senders: Vec<String> = received
            .lock()
            .iter()
            .map(|trap| trap["sourceIpAddress"].as_str().unwrap_or("").to_string())
            .collect();
        senders.sort();
        assert_eq!(senders, vec!["127.0.0.1", "::1"]);
        Ok(())
    }
}
