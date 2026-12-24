//! Passive UDP SNMP v1/v2c/v3 Trap & Inform receiver (`SnmpTrapReceiver`).
//!
//! Decodes incoming SNMP traps and informs using `monitors::snmp`'s BER codec,
//! maps SNMPv1 generic/enterprise traps to RFC 3584 notification OIDs, validates
//! SNMPv3 USM credentials with constant-time HMAC checks, sends GetResponse ACKs
//! for InformRequests, applies the probe's limit a minute, and batches forwards to
//! `POST /probe/snmp-trap/batch`.

use crate::client::{ProbeApiClient, SnmpTrapBatchAnswer};
use crate::monitors::snmp::{
    decode_snmp_message, decode_snmp_v3_envelope, decode_snmp_v3_scoped_pdu,
    encode_snmp_v1_v2c_message, encode_snmp_v3_priv_pdu_message, localize_snmp_v3_key,
    localize_snmp_v3_priv_key, parse_snmp_v3_auth_protocol, parse_snmp_v3_priv_protocol,
    parse_snmp_v3_security_level, peek_snmp_version, trap_value_text, verify_snmp_v3_hmac,
    SnmpMessage, SnmpV3AuthProtocol, SnmpV3Envelope, SnmpV3Pdu, SnmpV3PrivProtocol,
    SnmpV3SecurityContext, SnmpVersion, PDU_GET_RESPONSE, PDU_INFORM_REQUEST, PDU_TRAP_V1,
    PDU_TRAP_V2,
};
use crate::receivers::{
    bind_udp, forward_with_retries, normalize_source_ip, recv_from_any, take_one, ListenAddresses,
    MinuteLimiter,
};
use crate::wire::{SnmpSecurityLevel, SnmpTrap, SnmpTrapVarbind};
use chrono::Utc;
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use rand::Rng;
use serde_json::{json, Map, Value};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;

/// OID carrying the notification identifier in SNMPv2c/v3 traps (`snmpTrapOID.0`).
pub const SNMP_TRAP_OID_VARBIND: &str = "1.3.6.1.6.3.1.1.4.1.0";
/// Traps held waiting for OneUptime, at least: the limit a minute when it is more
/// (`MAX_SNMP_TRAPS_WAITING_TO_FORWARD`).
pub const MAX_BUFFERED_SNMP_TRAPS: usize = 2000;
/// Maximum traps sent per HTTP batch request.
pub const SNMP_TRAP_FLUSH_BATCH_SIZE: usize = 50;
/// The most logins of one user name that a trap is tried with (`MAX_CANDIDATES_PER_MESSAGE`).
const MAX_USERS_TRIED: usize = 64;

/// Configured SNMPv3 USM user allowed to authenticate/decrypt incoming v3 traps/informs.
#[derive(Debug, Clone)]
pub struct SnmpV3TrapUser {
    /// USM user name (`securityName`).
    pub user_name: String,
    /// Minimum required security level.
    pub security_level: SnmpSecurityLevel,
    /// Optional auth protocol + passphrase (required for `authNoPriv`/`authPriv`).
    pub auth: Option<(SnmpV3AuthProtocol, String)>,
    /// Optional privacy protocol + passphrase (required for `authPriv`).
    pub priv_config: Option<(SnmpV3PrivProtocol, String)>,
    /// The addresses of the devices that carry it. Traps from them are tried with it first.
    pub addresses: Vec<IpAddr>,
    /// Optional credential holder metadata echoed onto `SnmpTrap.signedBy`.
    pub signed_by: Option<Value>,
}

/// Parses the `/probe/snmp-trap/receiver` JSON response into authorized [`SnmpV3TrapUser`] entries.
///
/// Accepts the server's `users` array (`username`/`userName`, `securityLevel`, `authProtocol`,
/// `authKey`, `privProtocol`, `privKey`, optional `addresses`, `projectId`,
/// `signedBy`/`heldBy`), skipping malformed entries or credentials with unrecognized protocols or
/// missing keys. The `engineId` that the first Rust servers send is passed over: a device that
/// was replaced has another one, and signs with the same keys. Those servers name a login once
/// for each engine ID of its devices: it is one user, held by all of them.
pub fn parse_v3_users_from_receiver_response(body: &Value) -> Vec<SnmpV3TrapUser> {
    let Some(arr) = body.get("users").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<SnmpV3TrapUser> = Vec::with_capacity(arr.len());
    let mut places = HashMap::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(user_name) = obj
            .get("username")
            .or_else(|| obj.get("userName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
        else {
            continue;
        };
        let security_level = match obj.get("securityLevel").and_then(Value::as_str) {
            Some(raw) => match parse_snmp_v3_security_level(raw) {
                Ok(lvl) => lvl,
                Err(_) => continue,
            },
            None => SnmpSecurityLevel::NoAuthNoPriv,
        };

        let auth = if security_level == SnmpSecurityLevel::NoAuthNoPriv {
            None
        } else {
            let Some(auth_key) = obj
                .get("authKey")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                continue;
            };
            let auth_proto = match obj
                .get("authProtocol")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match parse_snmp_v3_auth_protocol(raw) {
                    Ok(p) => p,
                    Err(_) => continue,
                },
                None => SnmpV3AuthProtocol::Md5,
            };
            Some((auth_proto, auth_key))
        };

        let priv_config = if security_level != SnmpSecurityLevel::AuthPriv {
            None
        } else {
            let Some(priv_key) = obj
                .get("privKey")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                continue;
            };
            let priv_proto = match obj
                .get("privProtocol")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match parse_snmp_v3_priv_protocol(raw) {
                    Ok(p) => p,
                    Err(_) => continue,
                },
                None => SnmpV3PrivProtocol::Des,
            };
            Some((priv_proto, priv_key))
        };

        let addresses = obj
            .get("addresses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|address| address.as_str()?.trim().parse().ok())
            .collect();

        let signed_by = obj
            .get("signedBy")
            .or_else(|| obj.get("heldBy"))
            .filter(|v| v.is_object())
            .cloned()
            .or_else(|| {
                obj.get("projectId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|pid| json!({ "projectIds": [pid] }))
            });

        let user = SnmpV3TrapUser {
            user_name,
            security_level,
            auth,
            priv_config,
            addresses,
            signed_by,
        };
        let login = (
            user.user_name.clone(),
            security_level,
            user.auth.clone(),
            user.priv_config.clone(),
        );
        match places.entry(login) {
            Entry::Vacant(place) => {
                place.insert(out.len());
                out.push(user);
            }
            Entry::Occupied(place) => {
                if let Some(known) = out.get_mut(*place.get()) {
                    known.addresses.extend(user.addresses);
                    known.signed_by = holders_of_both(known.signed_by.take(), user.signed_by);
                }
            }
        }
    }
    out
}

/// Who holds a login that two entries name (`SnmpV3CredentialHolderUtil.merge`): the projects,
/// devices and sites of both. A list that one entry does not know is not known, and one longer
/// than a server takes is left out.
fn holders_of_both(one: Option<Value>, other: Option<Value>) -> Option<Value> {
    let (one, other) = (one?, other?);
    let mut holders = Map::new();
    for (list, most) in [("projectIds", 1000), ("deviceIds", 256), ("siteIds", 64)] {
        let (Some(ids), Some(more)) = (one[list].as_array(), other[list].as_array()) else {
            continue;
        };
        let mut ids = ids.clone();
        for id in more {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        if ids.len() <= most {
            holders.insert(list.to_string(), Value::Array(ids));
        }
    }
    holders
        .contains_key("projectIds")
        .then_some(Value::Object(holders))
}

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

/// Outcome of parsing a raw UDP SNMP trap/inform datagram.
#[derive(Debug, Clone)]
pub struct ParsedTrapDatagram {
    /// Normalized `SnmpTrap` wire payload ready to forward.
    pub trap: SnmpTrap,
    /// Optional UDP GetResponse acknowledgement packet (present for InformRequests).
    pub inform_ack_packet: Option<Vec<u8>>,
}

struct VerifiedV3Trap {
    msg: SnmpMessage,
    auth_key: Option<(SnmpV3AuthProtocol, Vec<u8>)>,
    priv_key: Option<(SnmpV3PrivProtocol, Vec<u8>)>,
    signed_by: Option<Value>,
}

fn security_level_rank(level: SnmpSecurityLevel) -> u8 {
    match level {
        SnmpSecurityLevel::NoAuthNoPriv => 0,
        SnmpSecurityLevel::AuthNoPriv => 1,
        SnmpSecurityLevel::AuthPriv => 2,
    }
}

fn verify_and_decode_v3_trap(
    raw_datagram: &[u8],
    env: &SnmpV3Envelope<'_>,
    source_ip: &str,
    v3_users: &HashMap<String, Vec<SnmpV3TrapUser>>,
) -> Result<VerifiedV3Trap, String> {
    let candidates = v3_users
        .get(&env.user_name)
        .filter(|list| !list.is_empty())
        .ok_or_else(|| format!("unknown SNMPv3 trap user '{}'", env.user_name))?;

    let pkt_rank = security_level_rank(env.security_level);
    let mut last_err = format!(
        "SNMPv3 trap verification failed for user '{}'",
        env.user_name
    );

    let source = source_ip.parse::<IpAddr>().ok();
    let (of_source, others): (Vec<_>, Vec<_>) = candidates
        .iter()
        .partition(|user| source.is_some_and(|source| user.addresses.contains(&source)));
    for user in of_source.into_iter().chain(others).take(MAX_USERS_TRIED) {
        if pkt_rank < security_level_rank(user.security_level) {
            last_err = "SNMPv3 trap security level below user requirement".to_string();
            continue;
        }

        let localized_auth = if env.security_level != SnmpSecurityLevel::NoAuthNoPriv {
            if env.auth_params.is_empty() {
                last_err = "SNMPv3 trap missing authentication digest".to_string();
                continue;
            }
            let Some((alg, ref passphrase)) = user.auth else {
                last_err = "SNMPv3 trap user missing authentication key".to_string();
                continue;
            };
            let localized = localize_snmp_v3_key(passphrase, &env.engine_id, alg);
            if !verify_snmp_v3_hmac(raw_datagram, &env.auth_params, &localized, alg) {
                last_err = "SNMPv3 trap HMAC verification failed".to_string();
                continue;
            }
            Some((alg, localized))
        } else {
            None
        };

        let (msg, localized_priv) = if env.security_level == SnmpSecurityLevel::AuthPriv
            || env.msg_data_tag == 0x04
        {
            if env.security_level != SnmpSecurityLevel::AuthPriv || env.msg_data_tag != 0x04 {
                last_err = "SNMPv3 authPriv trap missing encrypted ScopedPDU".to_string();
                continue;
            }
            let Some((auth_alg, _)) = user.auth else {
                last_err =
                    "SNMPv3 trap user missing authentication protocol for privacy key".to_string();
                continue;
            };
            let Some((priv_alg, ref priv_pass)) = user.priv_config else {
                last_err = "SNMPv3 trap user missing privacy key".to_string();
                continue;
            };
            let priv_key = localize_snmp_v3_priv_key(priv_pass, &env.engine_id, auth_alg, priv_alg);
            match decode_snmp_v3_scoped_pdu(env, Some((priv_alg, &priv_key))) {
                Ok(decoded) => (decoded, Some((priv_alg, priv_key))),
                Err(e) => {
                    last_err = format!("SNMPv3 trap decryption failed: {e}");
                    continue;
                }
            }
        } else {
            match decode_snmp_v3_scoped_pdu(env, None) {
                Ok(decoded) => (decoded, None),
                Err(e) => {
                    last_err = e.to_string();
                    continue;
                }
            }
        };

        let signed_by = if env.security_level != SnmpSecurityLevel::NoAuthNoPriv {
            user.signed_by.clone()
        } else {
            None
        };

        return Ok(VerifiedV3Trap {
            msg,
            auth_key: localized_auth,
            priv_key: localized_priv,
            signed_by,
        });
    }

    Err(last_err)
}

/// Parses a raw SNMP v1/v2c/v3 trap or inform datagram, validating SNMPv3 USM
/// credentials (and decrypting `authPriv` ScopedPDUs) against `v3_users` when version is v3.
pub fn parse_trap_datagram(
    datagram: &[u8],
    source_ip: &str,
    v3_users: &HashMap<String, Vec<SnmpV3TrapUser>>,
) -> Result<ParsedTrapDatagram, String> {
    let version = peek_snmp_version(datagram).map_err(|e| e.to_string())?;
    let (msg, v3_ack_auth, v3_ack_priv, signed_by) = if version == SnmpVersion::V3 {
        let env = decode_snmp_v3_envelope(datagram).map_err(|e| e.to_string())?;
        let verified = verify_and_decode_v3_trap(datagram, &env, source_ip, v3_users)?;
        (
            verified.msg,
            verified.auth_key,
            verified.priv_key,
            verified.signed_by,
        )
    } else {
        let decoded = decode_snmp_message(datagram).map_err(|e| e.to_string())?;
        (decoded, None, None, None)
    };

    if !matches!(msg.pdu_tag, PDU_TRAP_V1 | PDU_TRAP_V2 | PDU_INFORM_REQUEST) {
        return Err(format!(
            "ignoring non-trap SNMP PDU tag 0x{:02x}",
            msg.pdu_tag
        ));
    }

    let is_inform = msg.pdu_tag == PDU_INFORM_REQUEST;
    let (trap_oid, varbinds) = if let Some(ref v1) = msg.v1_trap {
        let oid = map_v1_trap_oid(&v1.enterprise, v1.generic_trap, v1.specific_trap);
        let vbs = v1
            .varbinds
            .iter()
            .map(|vb| SnmpTrapVarbind {
                oid: vb.oid.clone(),
                value: trap_value_text(&vb.value),
            })
            .collect();
        (oid, vbs)
    } else {
        let oid = msg
            .varbinds
            .iter()
            .find(|vb| vb.oid == SNMP_TRAP_OID_VARBIND)
            .map(|vb| vb.value.to_display_string())
            .ok_or_else(|| "SNMPv2c/v3 trap missing snmpTrapOID.0 varbind".to_string())?;
        let vbs = msg
            .varbinds
            .iter()
            .map(|vb| SnmpTrapVarbind {
                oid: vb.oid.clone(),
                value: trap_value_text(&vb.value),
            })
            .collect();
        (oid, vbs)
    };

    let inform_ack_packet = if is_inform && msg.version == SnmpVersion::V2c {
        encode_snmp_v1_v2c_message(
            SnmpVersion::V2c,
            msg.community.as_deref().unwrap_or("public"),
            PDU_GET_RESPONSE,
            msg.request_id,
            0,
            0,
            &msg.varbinds,
        )
        .ok()
    } else if is_inform && msg.version == SnmpVersion::V3 {
        if let Some(ref hdr) = msg.v3 {
            let auth_ref = v3_ack_auth
                .as_ref()
                .map(|(alg, key)| (*alg, key.as_slice()));
            let mut salt: [u8; 8] = rand::thread_rng().gen();
            if matches!(v3_ack_priv, Some((SnmpV3PrivProtocol::Des, _))) {
                salt[0..4].copy_from_slice(&(hdr.engine_boots as u32).to_be_bytes());
            }
            let priv_ref = v3_ack_priv
                .as_ref()
                .map(|(alg, key)| (*alg, key.as_slice(), salt));
            encode_snmp_v3_priv_pdu_message(
                hdr.msg_id,
                SnmpV3SecurityContext {
                    engine_id: &hdr.engine_id,
                    engine_boots: hdr.engine_boots,
                    engine_time: hdr.engine_time,
                    user_name: &hdr.user_name,
                    context_name: &hdr.context_name,
                    auth: auth_ref,
                    privacy: priv_ref,
                },
                SnmpV3Pdu {
                    pdu_tag: PDU_GET_RESPONSE,
                    request_id: msg.request_id,
                    error_status_or_non_rep: 0,
                    error_index_or_max_rep: 0,
                    varbinds: &msg.varbinds,
                },
            )
            .ok()
        } else {
            None
        }
    } else {
        None
    };

    let (security_name, security_level, engine_id, context_name) = match msg.v3 {
        Some(ref hdr) => (
            Some(hdr.user_name.clone()),
            Some(hdr.security_level),
            Some(hex::encode_upper(&hdr.engine_id)),
            if hdr.context_name.is_empty() {
                None
            } else {
                Some(hdr.context_name.clone())
            },
        ),
        None => (None, None, None, None),
    };

    let version_str = match msg.version {
        SnmpVersion::V1 => "1",
        SnmpVersion::V2c => "2c",
        SnmpVersion::V3 => "3",
    };

    Ok(ParsedTrapDatagram {
        trap: SnmpTrap {
            source_ip_address: source_ip.to_string(),
            trap_oid,
            snmp_version: version_str.to_string(),
            community: msg.community,
            received_at: Utc::now(),
            varbinds,
            is_inform: if is_inform { Some(true) } else { None },
            security_name,
            security_level,
            engine_id,
            signed_by,
            context_name,
        },
        inform_ack_packet,
    })
}

/// Stateful UDP SNMP Trap & Inform receiver with the probe's limit a minute and batch forwarding.
#[derive(Debug, Clone)]
pub struct SnmpTrapReceiver {
    client: ProbeApiClient,
    limiter: Arc<MinuteLimiter>,
    v3_users: Arc<Mutex<HashMap<String, Vec<SnmpV3TrapUser>>>>,
    buffer: Arc<Mutex<VecDeque<SnmpTrap>>>,
    max_buffer: usize,
    flush_batch_size: usize,
    /// Held while a flush runs: a flush asked for meanwhile has nothing to add.
    flushing: Arc<tokio::sync::Mutex<()>>,
}

impl SnmpTrapReceiver {
    /// Creates a new `SnmpTrapReceiver`, which forwards `rate_limit_per_minute` traps a minute at
    /// most, whoever sends them, and holds as many waiting for OneUptime, 2,000 at least
    /// (`maxWaiting` of Node's `SnmpTrapForwarder`).
    pub fn new(client: ProbeApiClient, rate_limit_per_minute: u32) -> Self {
        let limiter = MinuteLimiter::new(rate_limit_per_minute);
        let max_buffer = MAX_BUFFERED_SNMP_TRAPS.max(limiter.limit_per_minute() as usize);
        Self {
            client,
            limiter: Arc::new(limiter),
            v3_users: Arc::new(Mutex::new(HashMap::new())),
            buffer: Arc::new(Mutex::new(VecDeque::new())),
            max_buffer,
            flush_batch_size: SNMP_TRAP_FLUSH_BATCH_SIZE,
            flushing: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Replaces the authorized SNMPv3 USM user table, preserving multiple credentials
    /// sharing the same `user_name` across devices or projects.
    pub fn set_v3_users(&self, users: Vec<SnmpV3TrapUser>) {
        let mut guard = self.v3_users.lock();
        guard.clear();
        for u in users {
            guard.entry(u.user_name.clone()).or_default().push(u);
        }
    }

    /// Returns the total number of configured SNMPv3 trap credentials across all usernames.
    pub fn v3_user_count(&self) -> usize {
        self.v3_users.lock().values().map(Vec::len).sum()
    }

    /// Current number of traps buffered awaiting batch upload.
    pub fn buffered_count(&self) -> usize {
        self.buffer.lock().len()
    }

    /// Handles a single incoming UDP datagram, returning an optional Inform ACK packet.
    ///
    /// A datagram spends a slot of the probe's limit a minute before it is read: reading an
    /// SNMPv3 trap derives its user's keys, and the limit is what bounds that work. Node
    /// counted the traps it forwarded, and bounded the key derivations apart.
    pub fn ingest_datagram(&self, datagram: &[u8], peer: SocketAddr) -> Option<Vec<u8>> {
        let src = normalize_source_ip(peer.ip());
        let admission = self.limiter.take();
        if admission.dropped_last_minute > 0 {
            tracing::warn!(
                "SNMP trap receiver dropped {} traps in the last minute (rate limit: {}/min)",
                admission.dropped_last_minute,
                self.limiter.limit_per_minute()
            );
        }
        if !admission.allowed {
            return None;
        }
        let users_snapshot = self.v3_users.lock().clone();
        match parse_trap_datagram(datagram, &src, &users_snapshot) {
            Ok(parsed) => {
                let shed = {
                    let mut buf = self.buffer.lock();
                    let mut shed = 0usize;
                    while buf.len() >= self.max_buffer && buf.pop_front().is_some() {
                        shed += 1;
                    }
                    buf.push_back(parsed.trap);
                    shed
                };
                if shed > 0 {
                    tracing::warn!(
                        "SNMP trap receiver: more than {} traps were waiting for OneUptime, so the oldest {shed} were not forwarded.",
                        self.max_buffer
                    );
                }
                parsed.inform_ack_packet
            }
            Err(reason) => {
                tracing::debug!(source = %src, %reason, "rejected incoming SNMP trap datagram");
                None
            }
        }
    }

    /// Flushes all currently buffered traps to OneUptime in batches. A batch that is not stored
    /// is logged, and the next one gets its own tries; the error says the last one lost. A
    /// OneUptime without the batch route is sent the traps one at a time, each with its own
    /// tries.
    pub async fn flush(&self) -> Result<usize, String> {
        let Ok(_flushing) = self.flushing.try_lock() else {
            return Ok(0);
        };
        let mut total_sent = 0usize;
        let mut lost = None;
        loop {
            let batch: Vec<SnmpTrap> = {
                let mut buf = self.buffer.lock();
                let take = buf.len().min(self.flush_batch_size);
                buf.drain(..take).collect()
            };
            if batch.is_empty() {
                break;
            }
            let n = batch.len();
            match forward_with_retries(|| self.client.send_snmp_trap_batch_route(&batch)).await {
                Ok(SnmpTrapBatchAnswer::Taken) => total_sent += n,
                Ok(SnmpTrapBatchAnswer::NoBatchRoute) => {
                    for trap in &batch {
                        match forward_with_retries(|| self.client.send_snmp_trap(trap)).await {
                            Ok(()) => total_sent += 1,
                            Err(failure) => {
                                let line = format!(
                                    "SNMP trap forward failed: OneUptime did not record the trap {} from {}: {failure}.",
                                    trap.trap_oid, trap.source_ip_address
                                );
                                tracing::error!("{line}");
                                lost = Some(line);
                            }
                        }
                    }
                }
                Err(failure) => {
                    let line = format!(
                        "SNMP trap forward failed: OneUptime did not record a batch of {n} trap(s): {failure}."
                    );
                    tracing::error!("{line}");
                    lost = Some(line);
                }
            }
        }
        match lost {
            Some(line) => Err(line),
            None => Ok(total_sent),
        }
    }

    /// Runs the UDP listener and periodic flush loop until `shutdown` fires.
    pub async fn run_on_socket(
        self,
        socket: UdpSocket,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        self.run_on_sockets(vec![socket], flush_interval, shutdown)
            .await;
    }

    /// Runs the receiver on `sockets` (a port's IPv4 and IPv6 sockets) and a periodic flush,
    /// until `shutdown` fires. An inform is acknowledged on the socket it came in on.
    pub async fn run_on_sockets(
        self,
        sockets: Vec<UdpSocket>,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        let mut buf = [0u8; 65535];
        let mut tick = tokio::time::interval(flush_interval);
        let mut shutdown_fut = Box::pin(shutdown.wait());

        loop {
            tokio::select! {
                _ = &mut shutdown_fut => {
                    let _ = self.flush().await;
                    return;
                }
                _ = tick.tick() => {
                    if self.buffered_count() > 0 {
                        let _ = self.flush().await;
                    }
                }
                (index, res) = recv_from_any(&sockets, &mut buf) => {
                    if let Some(socket) = sockets.get(index) {
                        self.on_recv(socket, res, &buf).await;
                    }
                }
            }
        }
    }

    /// Handles one `recv_from` result: acknowledges informs, buffers the trap and
    /// flushes early once a full batch is buffered. A failed receive is skipped.
    async fn on_recv(
        &self,
        socket: &UdpSocket,
        res: std::io::Result<(usize, SocketAddr)>,
        buf: &[u8],
    ) {
        if let Ok((len, peer)) = res {
            let take = || self.ingest_datagram(&buf[..len], peer);
            if let Some(ack) = take_one("An SNMP trap", peer, take).await.flatten() {
                let _ = socket.send_to(&ack, peer).await;
            }
            if self.buffered_count() >= self.flush_batch_size {
                let _ = self.flush().await;
            }
        }
    }
}

/// The receiver's sockets on `port`: `BIND_HOST`'s, and IPv6 beside it when that is every IPv4
/// address. Says in the log why IPv6 did not open.
pub async fn bind_trap_port(bind_host: &str, port: u16) -> std::io::Result<Vec<UdpSocket>> {
    let addresses = ListenAddresses::of(bind_host, port)?;
    let (sockets, ipv6_error) = bind_udp(addresses).await?;
    if let Some(error) = ipv6_error {
        tracing::warn!(
            "SNMP trap receiver could not bind udp6 port {port} ({error}); this host may not have IPv6. Traps sent over IPv4 are still received."
        );
    }
    Ok(sockets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::snmp::{
        decode_snmp_message_with_priv, encode_snmp_v1_trap, encode_snmp_v3_message, SnmpError,
        SnmpV1TrapPdu, SnmpValue, SnmpVarbind,
    };
    use crate::test_support::{joined, probe_client, spawn_ingest_collector};
    use axum::http::StatusCode;
    use ou_runtime::ShutdownController;
    use serde_json::json;
    use std::net::Ipv4Addr;

    const TRAP_BATCH_ROUTE: &str = "/probe-ingest/probe/snmp-trap/batch";
    const ENGINE_ID: [u8; 5] = [0x80, 0x00, 0x1f, 0x88, 0x01];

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

        // Rate-limited ingest_datagram & buffer eviction
        let mut limited = SnmpTrapReceiver::new(probe_client(&base_url)?, 2); // per-source=1
        limited.max_buffer = 1;
        let _ = limited.ingest_datagram(&v1_pkt, "10.0.0.1:162".parse()?);
        assert_eq!(limited.buffered_count(), 1);
        // Same source hits per-source rate limit
        assert!(limited
            .ingest_datagram(&v1_pkt, "10.0.0.1:162".parse()?)
            .is_none());
        // Different source allowed, triggers buffer eviction (max_buffer=1)
        let _ = limited.ingest_datagram(&v1_pkt, "10.0.0.2:162".parse()?);
        assert_eq!(limited.buffered_count(), 1);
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
        let err = parse_trap_datagram(&pkt, "10.0.0.1", &users).err();
        assert_eq!(
            err.as_deref(),
            Some("SNMPv3 trap missing authentication digest")
        );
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
        let peer: SocketAddr = "10.0.0.1:162".parse()?;

        let first = v2c_trap(1)?;
        receiver
            .on_recv(&socket, Ok((first.len(), peer)), &first)
            .await;
        receiver
            .on_recv(&socket, Err(std::io::Error::other("recv failed")), &[])
            .await;
        assert_eq!(receiver.buffered_count(), 1);
        assert!(received.lock().is_empty());

        let second = v2c_trap(2)?;
        receiver
            .on_recv(&socket, Ok((second.len(), peer)), &second)
            .await;
        assert_eq!(receiver.buffered_count(), 0);
        assert_eq!(received.lock().len(), 2);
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

            // InformRequest -> must return authenticated + encrypted GetResponse ACK!
            let inform_pkt = encode_snmp_v3_priv_pdu_message(
                99,
                SnmpV3SecurityContext {
                    engine_id: &eng,
                    engine_boots: 4,
                    engine_time: 260,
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
        let mut users: Vec<Value> = (0..MAX_USERS_TRIED)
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

    #[test]
    fn one_sender_may_take_the_whole_limit_and_a_full_queue_says_what_it_dropped(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (logs, _guard) = crate::test_support::capture_logs();
        let receiver = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 2);
        let switch: SocketAddr = "10.0.0.1:162".parse()?;
        let router: SocketAddr = "10.0.0.2:162".parse()?;
        receiver.ingest_datagram(&v2c_trap(1)?, switch);
        receiver.ingest_datagram(&v2c_trap(2)?, switch);
        receiver.ingest_datagram(&v2c_trap(3)?, router);
        assert_eq!(receiver.buffered_count(), 2);
        assert_eq!(receiver.limiter.dropped_total(), 1);

        // Traps waiting for OneUptime: 2,000 at least, the limit a minute when it is more.
        assert_eq!(receiver.max_buffer, MAX_BUFFERED_SNMP_TRAPS);
        let busy = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 5000);
        assert_eq!(busy.max_buffer, 5000);
        // A queue OneUptime has not taken for minutes: its oldest go, and the log says so.
        let mut stuck = SnmpTrapReceiver::new(probe_client("http://127.0.0.1:9")?, 100);
        stuck.max_buffer = 3;
        for request_id in 0..4 {
            stuck.ingest_datagram(&v2c_trap(request_id)?, router);
        }
        assert_eq!(stuck.buffered_count(), 3);
        assert_eq!(
            logs.count(
                "SNMP trap receiver: more than 3 traps were waiting for OneUptime, so the oldest 1 were not forwarded."
            ),
            1
        );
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
        let sockets = bind_trap_port("0.0.0.0", port).await?;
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
