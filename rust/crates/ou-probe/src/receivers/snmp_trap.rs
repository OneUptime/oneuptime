//! Passive UDP SNMP v1/v2c/v3 Trap & Inform receiver (`SnmpTrapReceiver`).
//!
//! Decodes incoming SNMP traps and informs using `monitors::snmp`'s BER codec,
//! maps SNMPv1 generic/enterprise traps to RFC 3584 notification OIDs, validates
//! SNMPv3 USM credentials with constant-time HMAC checks, sends GetResponse ACKs
//! for InformRequests, applies per-source rate limiting, and batches forwards to
//! `POST /probe/snmp-trap/batch`.

use crate::client::ProbeApiClient;
use crate::monitors::snmp::{
    compute_snmp_v3_hmac, decode_snmp_message, encode_snmp_v1_v2c_message, localize_snmp_v3_key,
    SnmpV3AuthProtocol, SnmpV3Header, SnmpVersion, PDU_GET_RESPONSE, PDU_INFORM_REQUEST,
    PDU_TRAP_V1, PDU_TRAP_V2,
};
use crate::receivers::{normalize_source_ip, PerSourceRateLimiter};
use crate::wire::{SnmpSecurityLevel, SnmpTrap, SnmpTrapVarbind};
use chrono::Utc;
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::net::UdpSocket;

/// OID carrying the notification identifier in SNMPv2c/v3 traps (`snmpTrapOID.0`).
pub const SNMP_TRAP_OID_VARBIND: &str = "1.3.6.1.6.3.1.1.4.1.0";
/// Maximum buffered traps awaiting batch forward.
pub const MAX_BUFFERED_SNMP_TRAPS: usize = 1000;
/// Maximum traps sent per HTTP batch request.
pub const SNMP_TRAP_FLUSH_BATCH_SIZE: usize = 50;

/// Configured SNMPv3 USM user allowed to authenticate incoming v3 traps/informs.
#[derive(Debug, Clone)]
pub struct SnmpV3TrapUser {
    /// USM user name (`securityName`).
    pub user_name: String,
    /// Minimum required security level.
    pub security_level: SnmpSecurityLevel,
    /// Optional auth protocol + passphrase (required for `authNoPriv`/`authPriv`).
    pub auth: Option<(SnmpV3AuthProtocol, String)>,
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

/// Parses a raw SNMP v1/v2c/v3 trap or inform datagram, validating SNMPv3 USM
/// credentials against `v3_users` when version is v3.
pub fn parse_trap_datagram(
    datagram: &[u8],
    source_ip: &str,
    v3_users: &HashMap<String, SnmpV3TrapUser>,
) -> Result<ParsedTrapDatagram, String> {
    let msg = decode_snmp_message(datagram).map_err(|e| e.to_string())?;
    if !matches!(msg.pdu_tag, PDU_TRAP_V1 | PDU_TRAP_V2 | PDU_INFORM_REQUEST) {
        return Err(format!(
            "ignoring non-trap SNMP PDU tag 0x{:02x}",
            msg.pdu_tag
        ));
    }

    // The decoder attaches a USM header to every SNMPv3 message and to no other.
    if let Some(ref usm) = msg.v3 {
        verify_v3_trap_auth(datagram, usm, v3_users)?;
    }

    let is_inform = msg.pdu_tag == PDU_INFORM_REQUEST;
    let (trap_oid, varbinds) = if let Some(ref v1) = msg.v1_trap {
        let oid = map_v1_trap_oid(&v1.enterprise, v1.generic_trap, v1.specific_trap);
        let vbs = v1
            .varbinds
            .iter()
            .map(|vb| SnmpTrapVarbind {
                oid: vb.oid.clone(),
                value: vb.value.to_display_string(),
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
                value: vb.value.to_display_string(),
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
            context_name,
        },
        inform_ack_packet,
    })
}

fn verify_v3_trap_auth(
    raw_datagram: &[u8],
    hdr: &SnmpV3Header,
    v3_users: &HashMap<String, SnmpV3TrapUser>,
) -> Result<(), String> {
    let user = v3_users
        .get(&hdr.user_name)
        .ok_or_else(|| format!("unknown SNMPv3 trap user '{}'", hdr.user_name))?;

    if user.security_level != SnmpSecurityLevel::NoAuthNoPriv
        && hdr.security_level == SnmpSecurityLevel::NoAuthNoPriv
    {
        return Err("SNMPv3 trap security level below user requirement".to_string());
    }

    if hdr.security_level != SnmpSecurityLevel::NoAuthNoPriv {
        let Some((alg, ref passphrase)) = user.auth else {
            return Err("SNMPv3 trap user missing authentication key".to_string());
        };
        if hdr.auth_params.is_empty() {
            return Err("SNMPv3 trap missing authentication digest".to_string());
        }
        let localized = localize_snmp_v3_key(passphrase, &hdr.engine_id, alg);
        let zeroed = zero_first_occurrence(raw_datagram, &hdr.auth_params);
        // HMAC accepts keys of any length, so this cannot fail; an empty digest
        // would be rejected by the length check below anyway.
        let expected = compute_snmp_v3_hmac(&localized, &zeroed, alg).unwrap_or_default();
        if expected.len() != hdr.auth_params.len() || !bool::from(expected.ct_eq(&hdr.auth_params))
        {
            return Err("SNMPv3 trap HMAC verification failed".to_string());
        }
    }
    Ok(())
}

/// Copy of `data` with the first occurrence of `needle` overwritten by zeros: the
/// RFC 3414 form of a message whose `msgAuthenticationParameters` are blanked
/// before its HMAC is recomputed. `data` is returned unchanged if `needle` is absent.
fn zero_first_occurrence(data: &[u8], needle: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let found = data.windows(needle.len()).position(|w| w == needle);
    if let Some(slot) = found.and_then(|pos| out.get_mut(pos..pos + needle.len())) {
        slot.fill(0);
    }
    out
}

/// Stateful UDP SNMP Trap & Inform receiver with per-source rate limiting and batch forwarding.
#[derive(Debug, Clone)]
pub struct SnmpTrapReceiver {
    client: ProbeApiClient,
    limiter: Arc<PerSourceRateLimiter>,
    v3_users: Arc<Mutex<HashMap<String, SnmpV3TrapUser>>>,
    buffer: Arc<Mutex<VecDeque<SnmpTrap>>>,
    max_buffer: usize,
    flush_batch_size: usize,
}

impl SnmpTrapReceiver {
    /// Creates a new `SnmpTrapReceiver`.
    pub fn new(client: ProbeApiClient, rate_limit_per_minute: u32) -> Self {
        let per_source = (rate_limit_per_minute / 2).max(1);
        Self {
            client,
            limiter: Arc::new(PerSourceRateLimiter::new(rate_limit_per_minute, per_source)),
            v3_users: Arc::new(Mutex::new(HashMap::new())),
            buffer: Arc::new(Mutex::new(VecDeque::new())),
            max_buffer: MAX_BUFFERED_SNMP_TRAPS,
            flush_batch_size: SNMP_TRAP_FLUSH_BATCH_SIZE,
        }
    }

    /// Replaces the authorized SNMPv3 USM user table.
    pub fn set_v3_users(&self, users: Vec<SnmpV3TrapUser>) {
        let mut guard = self.v3_users.lock();
        guard.clear();
        for u in users {
            guard.insert(u.user_name.clone(), u);
        }
    }

    /// Current number of traps buffered awaiting batch upload.
    pub fn buffered_count(&self) -> usize {
        self.buffer.lock().len()
    }

    /// Handles a single incoming UDP datagram, returning an optional Inform ACK packet.
    pub fn ingest_datagram(&self, datagram: &[u8], peer: SocketAddr) -> Option<Vec<u8>> {
        let src = normalize_source_ip(peer.ip());
        if !self.limiter.allow(&src) {
            return None;
        }
        let users_snapshot = self.v3_users.lock().clone();
        match parse_trap_datagram(datagram, &src, &users_snapshot) {
            Ok(parsed) => {
                let mut buf = self.buffer.lock();
                if buf.len() >= self.max_buffer {
                    let _ = buf.pop_front();
                }
                buf.push_back(parsed.trap);
                parsed.inform_ack_packet
            }
            Err(reason) => {
                tracing::debug!(source = %src, %reason, "rejected incoming SNMP trap datagram");
                None
            }
        }
    }

    /// Flushes all currently buffered traps to OneUptime in batches.
    pub async fn flush(&self) -> Result<usize, String> {
        let mut total_sent = 0usize;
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
            self.client
                .send_snmp_trap_batch(&batch)
                .await
                .map_err(|e| e.to_string())?;
            total_sent += n;
        }
        Ok(total_sent)
    }

    /// Runs the UDP listener and periodic flush loop until `shutdown` fires.
    pub async fn run_on_socket(
        self,
        socket: UdpSocket,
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
                res = socket.recv_from(&mut buf) => self.on_recv(&socket, res, &buf).await,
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
            if let Some(ack) = self.ingest_datagram(&buf[..len], peer) {
                let _ = socket.send_to(&ack, peer).await;
            }
            if self.buffered_count() >= self.flush_batch_size {
                let _ = self.flush().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::snmp::{
        encode_snmp_v1_trap, encode_snmp_v3_message, SnmpV1TrapPdu, SnmpValue, SnmpVarbind,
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
            &eng,
            1,
            100,
            "trapuser",
            "VF:10",
            Some((SnmpV3AuthProtocol::Sha1, &key)),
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
            &eng,
            1,
            100,
            "trapuser",
            "",
            None,
            PDU_TRAP_V2,
            99,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.1".to_string()),
            }],
        )?;
        let v3_empty_vb = encode_snmp_v3_message(
            10,
            &eng,
            1,
            100,
            "trapuser",
            "",
            None,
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
            SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::AuthNoPriv,
                auth: None,
            },
        );
        assert!(parse_trap_datagram(&v3_noauth_pkt, "10.0.0.1", &users).is_err());
        // Auth packet when user has no auth key configured
        assert!(parse_trap_datagram(&v3_trap, "10.0.0.1", &users).is_err());
        // Bad HMAC on valid user
        users.insert(
            "trapuser".to_string(),
            SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::AuthNoPriv,
                auth: Some((SnmpV3AuthProtocol::Sha1, "wrong-secret".to_string())),
            },
        );
        assert!(parse_trap_datagram(&v3_trap, "10.0.0.1", &users).is_err());
        // NoAuthNoPriv user allowed cleanly
        users.insert(
            "trapuser".to_string(),
            SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::NoAuthNoPriv,
                auth: None,
            },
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
            &ENGINE_ID,
            1,
            100,
            "trapuser",
            "",
            None,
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
            SnmpV3TrapUser {
                user_name: "trapuser".to_string(),
                security_level: SnmpSecurityLevel::AuthNoPriv,
                auth: Some((SnmpV3AuthProtocol::Sha1, "trap-auth-secret".to_string())),
            },
        )]);
        let err = parse_trap_datagram(&pkt, "10.0.0.1", &users).err();
        assert_eq!(
            err.as_deref(),
            Some("SNMPv3 trap missing authentication digest")
        );
        Ok(())
    }

    #[test]
    fn zeroing_the_auth_digest_touches_only_its_first_occurrence() {
        assert_eq!(
            zero_first_occurrence(&[1, 7, 7, 2, 7, 7], &[7, 7]),
            vec![1, 0, 0, 2, 7, 7]
        );
        // A digest that is not in the message leaves it unchanged, so the
        // recomputed HMAC simply fails to match.
        assert_eq!(zero_first_occurrence(&[1, 2, 3], &[9, 9]), vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn flush_reports_a_rejected_upload() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _) = spawn_ingest_collector(
            TRAP_BATCH_ROUTE,
            "snmpTraps",
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await?;
        let receiver = SnmpTrapReceiver::new(probe_client(&base_url)?, 100);
        assert!(receiver
            .ingest_datagram(&v2c_trap(1)?, "10.0.0.1:162".parse()?)
            .is_none());
        assert_eq!(receiver.buffered_count(), 1);
        let err = receiver.flush().await.err().ok_or("flush should fail")?;
        assert!(err.contains("500"), "{err}");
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
}
