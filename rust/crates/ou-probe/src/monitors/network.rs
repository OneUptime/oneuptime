//! Network-layer monitor engines:
//! - `PortMonitor`: TCP connect with `PortMonitorTimings` (`dnsLookupInMs`, `tcpConnectInMs`, `totalConnectionInMs`)
//! - `PingMonitor`: ICMP echo statistics (`PingMonitorResponse`) + automatic TCP port 80 fallback (`PingFallback`)
//! - `NtpMonitor`: pure-Rust RFC 4330/5905 48-byte SNTP v4 codec + live UDP exchange
//! - `NetworkPathMonitor`: bounded concurrent DNS lookup + traceroute diagnostics (`NetworkPathTrace`)

use crate::wire::{
    DnsLookupResult, NetworkPathTrace, NtpLeapIndicator, NtpMonitorResponse, PingFallback,
    PingFallbackCause, PingMonitorResponse, PortMonitorTimings, ProbeAttempt, RequestFailedDetails,
    RequestFailedPhase, TraceRoute, TraceRouteHop,
};
use chrono::{DateTime, SecondsFormat, Utc};
use rand::Rng;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::net::{lookup_host, TcpStream, UdpSocket};
use tokio::sync::Semaphore;

/// Standard SNTP/NTP packet length (48 bytes).
pub const NTP_PACKET_LENGTH: usize = 48;
/// Seconds between NTP epoch (1900-01-01) and Unix epoch (1970-01-01).
pub const NTP_TO_UNIX_EPOCH_SECONDS: i64 = 2_208_988_800;
/// SNTP client version (v4).
pub const NTP_CLIENT_VERSION: u8 = 4;
/// NTP client mode (3).
pub const NTP_MODE_CLIENT: u8 = 3;
/// NTP server reply mode (4).
pub const NTP_MODE_SERVER: u8 = 4;
/// Default TCP port used when ICMP ping falls back to TCP (`80`).
pub const PING_FALLBACK_PORT: u16 = 80;

// ---------------------------------------------------------------------------
// PortMonitor
// ---------------------------------------------------------------------------

/// Result of a `PortMonitor` TCP connection check.
#[derive(Debug, Clone)]
pub struct PortMonitorOutcome {
    /// Whether TCP handshake succeeded.
    pub is_online: bool,
    /// Whether check timed out.
    pub is_timeout: bool,
    /// Total connection time in ms.
    pub response_time_in_ms: f64,
    /// Phase timings (`dnsLookupInMs` absent for IP literals).
    pub port_timings: PortMonitorTimings,
    /// Failure summary string.
    pub failure_cause: String,
    /// Structured failure phase metadata.
    pub request_failed_details: Option<RequestFailedDetails>,
    /// Per-attempt history.
    pub probe_attempts: Vec<ProbeAttempt>,
    /// Total attempts made.
    pub total_attempts: u32,
}

/// Checks TCP reachability of `host:port`, capturing DNS, TCP, and total timings.
pub async fn check_port(
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
) -> PortMonitorOutcome {
    let mut attempts = Vec::new();
    let max_attempts = retries.saturating_add(1);
    let mut attempt_num = 1u32;

    loop {
        let attempted_at = Utc::now();
        let total_start = Instant::now();

        let (addr, dns_ms) = if let Ok(ip) = host.parse::<IpAddr>() {
            (Ok(SocketAddr::new(ip, port)), None)
        } else {
            let dns_start = Instant::now();
            let resolved = tokio::time::timeout(timeout, lookup_host((host, port))).await;
            let elapsed = dns_start.elapsed().as_secs_f64() * 1000.0;
            match resolved {
                Ok(Ok(mut iter)) => match iter.next() {
                    Some(sa) => (Ok(sa), Some(elapsed)),
                    None => (
                        Err((
                            RequestFailedPhase::DnsResolution,
                            false,
                            format!("DNS returned no addresses for '{host}'"),
                        )),
                        Some(elapsed),
                    ),
                },
                Ok(Err(e)) => (
                    Err((
                        RequestFailedPhase::DnsResolution,
                        false,
                        format!("DNS resolution failed for '{host}': {e}"),
                    )),
                    Some(elapsed),
                ),
                Err(_) => (
                    Err((
                        RequestFailedPhase::RequestTimeout,
                        true,
                        format!("DNS resolution timed out for '{host}'"),
                    )),
                    Some(elapsed),
                ),
            }
        };

        let target_addr = match addr {
            Ok(sa) => sa,
            Err((phase, is_timeout, cause)) => {
                let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_num,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(total_ms),
                    response_code: None,
                    is_online: false,
                    failure_cause: Some(cause.clone()),
                });
                if attempt_num < max_attempts {
                    attempt_num += 1;
                    continue;
                }
                return PortMonitorOutcome {
                    is_online: false,
                    is_timeout,
                    response_time_in_ms: total_ms,
                    port_timings: PortMonitorTimings {
                        dns_lookup_in_ms: dns_ms,
                        tcp_connect_in_ms: None,
                        total_connection_in_ms: Some(total_ms),
                    },
                    failure_cause: cause.clone(),
                    request_failed_details: Some(RequestFailedDetails {
                        failed_phase: phase,
                        error_code: None,
                        error_description: cause,
                        raw_error_message: None,
                    }),
                    probe_attempts: attempts,
                    total_attempts: attempt_num,
                };
            }
        };

        let tcp_start = Instant::now();
        let conn = tokio::time::timeout(timeout, TcpStream::connect(target_addr)).await;
        let tcp_ms = tcp_start.elapsed().as_secs_f64() * 1000.0;
        let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;

        match conn {
            Ok(Ok(_stream)) => {
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_num,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(total_ms),
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
                return PortMonitorOutcome {
                    is_online: true,
                    is_timeout: false,
                    response_time_in_ms: total_ms,
                    port_timings: PortMonitorTimings {
                        dns_lookup_in_ms: dns_ms,
                        tcp_connect_in_ms: Some(tcp_ms),
                        total_connection_in_ms: Some(total_ms),
                    },
                    failure_cause: String::new(),
                    request_failed_details: None,
                    probe_attempts: attempts,
                    total_attempts: attempt_num,
                };
            }
            Ok(Err(e)) => {
                let cause = format!("TCP connect to {target_addr} failed: {e}");
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_num,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(total_ms),
                    response_code: None,
                    is_online: false,
                    failure_cause: Some(cause.clone()),
                });
                if attempt_num < max_attempts {
                    attempt_num += 1;
                    continue;
                }
                return PortMonitorOutcome {
                    is_online: false,
                    is_timeout: false,
                    response_time_in_ms: total_ms,
                    port_timings: PortMonitorTimings {
                        dns_lookup_in_ms: dns_ms,
                        tcp_connect_in_ms: Some(tcp_ms),
                        total_connection_in_ms: Some(total_ms),
                    },
                    failure_cause: cause.clone(),
                    request_failed_details: Some(RequestFailedDetails {
                        failed_phase: RequestFailedPhase::TcpConnection,
                        error_code: e.raw_os_error().map(|c| format!("OS_{c}")),
                        error_description: cause,
                        raw_error_message: None,
                    }),
                    probe_attempts: attempts,
                    total_attempts: attempt_num,
                };
            }
            Err(_) => {
                let cause = format!("TCP connect to {target_addr} timed out");
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_num,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(total_ms),
                    response_code: None,
                    is_online: false,
                    failure_cause: Some(cause.clone()),
                });
                if attempt_num < max_attempts {
                    attempt_num += 1;
                    continue;
                }
                return PortMonitorOutcome {
                    is_online: false,
                    is_timeout: true,
                    response_time_in_ms: total_ms,
                    port_timings: PortMonitorTimings {
                        dns_lookup_in_ms: dns_ms,
                        tcp_connect_in_ms: None,
                        total_connection_in_ms: Some(total_ms),
                    },
                    failure_cause: cause.clone(),
                    request_failed_details: Some(RequestFailedDetails {
                        failed_phase: RequestFailedPhase::RequestTimeout,
                        error_code: Some("ETIMEDOUT".to_string()),
                        error_description: cause,
                        raw_error_message: None,
                    }),
                    probe_attempts: attempts,
                    total_attempts: attempt_num,
                };
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PingMonitor + TCP port 80 fallback
// ---------------------------------------------------------------------------

/// Result of a `PingMonitor` execution (native ICMP or automatic TCP fallback).
#[derive(Debug, Clone)]
pub struct PingMonitorOutcome {
    /// Whether destination responded.
    pub is_online: bool,
    /// Whether check timed out.
    pub is_timeout: bool,
    /// Representative RTT in ms.
    pub response_time_in_ms: f64,
    /// Failure summary string.
    pub failure_cause: String,
    /// Packet-level ICMP statistics (present on native ICMP pings).
    pub ping_response: Option<PingMonitorResponse>,
    /// Populated when ICMP was unavailable/blocked and TCP fallback ran.
    pub ping_fallback: Option<PingFallback>,
    /// Port timings captured when TCP fallback ran.
    pub port_timings: Option<PortMonitorTimings>,
}

/// Computes `PingMonitorResponse` packet loss, min/max/avg RTT, and jitter (population std-dev)
/// from a sequence of sent probe count and observed RTT samples in milliseconds.
pub fn summarize_icmp_samples(packets_sent: u32, rtt_samples_ms: &[f64]) -> PingMonitorResponse {
    let sent = packets_sent.max(1);
    let received = u32::try_from(rtt_samples_ms.len())
        .unwrap_or(sent)
        .min(sent);
    let lost = sent.saturating_sub(received);
    let loss_pct = (f64::from(lost) / f64::from(sent)) * 100.0;

    if rtt_samples_ms.is_empty() {
        return PingMonitorResponse {
            packets_sent: sent,
            packets_received: 0,
            packet_loss_percent: 100.0,
            min_round_trip_time_in_ms: None,
            max_round_trip_time_in_ms: None,
            avg_round_trip_time_in_ms: None,
            jitter_in_ms: None,
            is_reachable: None,
            failure_cause: None,
        };
    }

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut sum = 0.0;
    for &v in rtt_samples_ms {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
        sum += v;
    }
    let avg = sum / (rtt_samples_ms.len() as f64);
    let variance = rtt_samples_ms
        .iter()
        .map(|&v| {
            let d = v - avg;
            d * d
        })
        .sum::<f64>()
        / (rtt_samples_ms.len() as f64);
    let jitter = variance.sqrt();

    PingMonitorResponse {
        packets_sent: sent,
        packets_received: received,
        packet_loss_percent: loss_pct,
        min_round_trip_time_in_ms: Some(min_v),
        max_round_trip_time_in_ms: Some(max_v),
        avg_round_trip_time_in_ms: Some(avg),
        jitter_in_ms: Some(jitter),
        is_reachable: None,
        failure_cause: None,
    }
}

/// Parses standard Linux/macOS `ping` stdout lines (e.g. `time=1.23 ms`) into RTT samples.
pub fn parse_ping_stdout_rtts(stdout: &str) -> Vec<f64> {
    let mut samples = Vec::new();
    for line in stdout.lines() {
        if let Some(pos) = line.find("time=") {
            let rest = &line[pos + 5..];
            let token = rest
                .split(|c: char| c.is_whitespace() || c == 'm')
                .next()
                .unwrap_or("");
            if let Ok(ms) = token.parse::<f64>() {
                if ms.is_finite() && ms >= 0.0 {
                    samples.push(ms);
                }
            }
        }
    }
    samples
}

/// Executes a Ping check: attempts native ICMP via system `ping` when `icmp_enabled` is true;
/// falls back automatically to TCP `fallback_port` (default 80) emitting `PingFallback` when
/// ICMP is disabled/unavailable (`no-icmp-on-probe`) or permission-denied.
pub async fn check_ping(
    host: &str,
    count: u32,
    timeout: Duration,
    icmp_enabled: bool,
    fallback_port: u16,
) -> PingMonitorOutcome {
    let packet_count = count.clamp(1, 10);
    if !icmp_enabled {
        return ping_tcp_fallback(
            host,
            fallback_port,
            timeout,
            PingFallbackCause::NoIcmpOnProbe,
            "ICMP capability disabled or unavailable on probe; checked TCP fallback port",
        )
        .await;
    }

    let timeout_secs = timeout.as_secs().max(1);
    let cmd_res = tokio::time::timeout(
        timeout + Duration::from_secs(2),
        tokio::process::Command::new("ping")
            .arg("-n")
            .arg("-c")
            .arg(packet_count.to_string())
            .arg("-W")
            .arg(timeout_secs.to_string())
            .arg(host)
            .output(),
    )
    .await;

    match cmd_res {
        Ok(Ok(output)) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            match classify_ping_output(
                host,
                packet_count,
                output.status.success(),
                &stdout,
                &stderr,
            ) {
                Some(outcome) => outcome,
                None => {
                    ping_tcp_fallback(
                        host,
                        fallback_port,
                        timeout,
                        PingFallbackCause::NoIcmpOnProbe,
                        stderr.trim(),
                    )
                    .await
                }
            }
        }
        Ok(Err(e)) => {
            ping_tcp_fallback(
                host,
                fallback_port,
                timeout,
                PingFallbackCause::NoIcmpOnProbe,
                &format!("ping binary unavailable: {e}"),
            )
            .await
        }
        Err(_) => PingMonitorOutcome {
            is_online: false,
            is_timeout: true,
            response_time_in_ms: timeout.as_secs_f64() * 1000.0,
            failure_cause: format!("ICMP ping to {host} timed out"),
            ping_response: Some(summarize_icmp_samples(packet_count, &[])),
            ping_fallback: None,
            port_timings: None,
        },
    }
}

fn classify_ping_output(
    host: &str,
    packet_count: u32,
    success: bool,
    stdout: &str,
    stderr: &str,
) -> Option<PingMonitorOutcome> {
    let stderr_lower = stderr.to_ascii_lowercase();
    if !success
        && (stderr_lower.contains("operation not permitted")
            || stderr_lower.contains("socket:")
            || stderr_lower.contains("permission denied"))
    {
        return None;
    }

    let samples = parse_ping_stdout_rtts(stdout);
    let stats = summarize_icmp_samples(packet_count, &samples);
    let is_online = stats.packets_received > 0;
    let avg_ms = stats.avg_round_trip_time_in_ms.unwrap_or(0.0);
    Some(PingMonitorOutcome {
        is_online,
        is_timeout: !is_online && stderr.trim().is_empty(),
        response_time_in_ms: avg_ms,
        failure_cause: if is_online {
            String::new()
        } else if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            format!("100% packet loss pinging {host}")
        },
        ping_response: Some(stats),
        ping_fallback: None,
        port_timings: None,
    })
}

async fn ping_tcp_fallback(
    host: &str,
    port: u16,
    timeout: Duration,
    cause: PingFallbackCause,
    reason: &str,
) -> PingMonitorOutcome {
    let port_res = check_port(host, port, timeout, 0).await;
    PingMonitorOutcome {
        is_online: port_res.is_online,
        is_timeout: port_res.is_timeout,
        response_time_in_ms: port_res.response_time_in_ms,
        failure_cause: port_res.failure_cause,
        ping_response: None,
        ping_fallback: Some(PingFallback {
            port,
            cause,
            reason: reason.chars().take(500).collect(),
        }),
        port_timings: Some(port_res.port_timings),
    }
}

// ---------------------------------------------------------------------------
// NtpMonitor (RFC 4330 / RFC 5905 48-byte SNTP v4 packet codec + UDP client)
// ---------------------------------------------------------------------------

/// Errors decoding or validating an NTP reply packet.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum NtpError {
    /// Datagram shorter than 48 bytes.
    #[error("NTP packet shorter than 48 bytes ({0} bytes)")]
    TooShort(usize),
    /// Packet mode was not Server (4).
    #[error("unexpected NTP mode {0} (expected server mode 4)")]
    UnexpectedMode(u8),
    /// NTP version out of supported range `1..=4`.
    #[error("unsupported NTP version {0}")]
    UnsupportedVersion(u8),
    /// Origin timestamp did not match client transmit nonce (stale or spoofed packet).
    #[error("NTP origin timestamp mismatch")]
    OriginMismatch,
}

/// Decoded raw fields of an NTP server reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NtpPacket {
    /// 2-bit leap indicator (`0..=3`).
    pub leap_indicator: NtpLeapIndicator,
    /// 3-bit NTP version (`1..=4`).
    pub version: u8,
    /// 3-bit mode (`4` for server reply).
    pub mode: u8,
    /// Stratum (`0` KoD, `1..=15` synced, `16` unsynced).
    pub stratum: u8,
    /// Signed log2 poll exponent.
    pub poll: i8,
    /// Signed log2 precision exponent.
    pub precision: i8,
    /// Raw 32-bit signed short-format root delay.
    pub root_delay_raw: u32,
    /// Raw 32-bit unsigned short-format root dispersion.
    pub root_dispersion_raw: u32,
    /// 4-byte reference identifier.
    pub reference_id: [u8; 4],
    /// 64-bit reference timestamp.
    pub reference_timestamp: [u8; 8],
    /// 64-bit origin timestamp (must echo client transmit nonce).
    pub origin_timestamp: [u8; 8],
    /// 64-bit server receive timestamp (T2).
    pub receive_timestamp: [u8; 8],
    /// 64-bit server transmit timestamp (T3).
    pub transmit_timestamp: [u8; 8],
}

impl NtpPacket {
    /// Encodes a 48-byte SNTP v4 client request carrying `transmit_nonce` at bytes `40..48`.
    pub fn build_client_request(transmit_nonce: [u8; 8]) -> [u8; NTP_PACKET_LENGTH] {
        let mut buf = [0u8; NTP_PACKET_LENGTH];
        buf[0] = (NTP_CLIENT_VERSION << 3) | NTP_MODE_CLIENT;
        buf[40..48].copy_from_slice(&transmit_nonce);
        buf
    }

    /// Generates a non-zero random 64-bit transmit nonce (RFC 5905 / data minimization).
    pub fn random_transmit_nonce() -> [u8; 8] {
        let mut rng = rand::thread_rng();
        loop {
            let nonce: [u8; 8] = rng.gen();
            if nonce != [0u8; 8] {
                return nonce;
            }
        }
    }

    /// Parses and validates an NTP server reply against `expected_nonce`.
    pub fn parse_server_reply(packet: &[u8], expected_nonce: &[u8; 8]) -> Result<Self, NtpError> {
        if packet.len() < NTP_PACKET_LENGTH {
            return Err(NtpError::TooShort(packet.len()));
        }
        let first = packet[0];
        let leap_indicator = NtpLeapIndicator::from_bits(first >> 6);
        let version = (first >> 3) & 0x07;
        let mode = first & 0x07;

        if mode != NTP_MODE_SERVER {
            return Err(NtpError::UnexpectedMode(mode));
        }
        if !(1..=NTP_CLIENT_VERSION).contains(&version) {
            return Err(NtpError::UnsupportedVersion(version));
        }

        let mut origin = [0u8; 8];
        origin.copy_from_slice(&packet[24..32]);
        if &origin != expected_nonce {
            return Err(NtpError::OriginMismatch);
        }

        let mut reference_id = [0u8; 4];
        reference_id.copy_from_slice(&packet[12..16]);
        let mut reference_timestamp = [0u8; 8];
        reference_timestamp.copy_from_slice(&packet[16..24]);
        let mut receive_timestamp = [0u8; 8];
        receive_timestamp.copy_from_slice(&packet[32..40]);
        let mut transmit_timestamp = [0u8; 8];
        transmit_timestamp.copy_from_slice(&packet[40..48]);

        Ok(Self {
            leap_indicator,
            version,
            mode,
            stratum: packet[1],
            poll: packet[2] as i8,
            precision: packet[3] as i8,
            root_delay_raw: u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
            root_dispersion_raw: u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]),
            reference_id,
            reference_timestamp,
            origin_timestamp: origin,
            receive_timestamp,
            transmit_timestamp,
        })
    }

    /// Encodes a Unix timestamp in milliseconds as an 8-byte RFC 5905 NTP timestamp.
    pub fn unix_ms_to_ntp_timestamp(unix_ms: i64) -> [u8; 8] {
        let total_secs = unix_ms.div_euclid(1000) + NTP_TO_UNIX_EPOCH_SECONDS;
        let rem_ms = unix_ms.rem_euclid(1000) as u64;
        let secs_u32 = total_secs as u32;
        let frac_u32 = ((rem_ms << 32) / 1000) as u32;
        let mut out = [0u8; 8];
        out[0..4].copy_from_slice(&secs_u32.to_be_bytes());
        out[4..8].copy_from_slice(&frac_u32.to_be_bytes());
        out
    }

    /// Decodes an 8-byte NTP timestamp into Unix milliseconds (era 0 for 1968–2036, era 1 for 2036–2104).
    pub fn ntp_timestamp_to_unix_ms(ts: &[u8; 8]) -> Option<f64> {
        if *ts == [0u8; 8] {
            return None;
        }
        let secs = u32::from_be_bytes([ts[0], ts[1], ts[2], ts[3]]);
        let frac = u32::from_be_bytes([ts[4], ts[5], ts[6], ts[7]]);
        let ntp_secs = if (secs & 0x8000_0000) != 0 {
            i64::from(secs)
        } else {
            i64::from(secs) + (1i64 << 32)
        };
        let unix_secs = ntp_secs - NTP_TO_UNIX_EPOCH_SECONDS;
        let frac_ms = (f64::from(frac) / 4_294_967_296.0) * 1000.0;
        Some((unix_secs as f64) * 1000.0 + frac_ms)
    }

    /// Evaluates clock offset, round-trip delay, reference ID, and synchronization status.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        &self,
        expected_nonce: &[u8; 8],
        t1_unix_ms: f64,
        t4_unix_ms: f64,
        response_time_in_ms: f64,
        server_address: String,
        port: u16,
        dns_lookup_in_ms: Option<f64>,
    ) -> NtpMonitorResponse {
        let kiss_code = if self.stratum == 0 {
            Some(
                self.reference_id
                    .iter()
                    .filter(|b| b.is_ascii_graphic())
                    .map(|&b| b as char)
                    .collect::<String>(),
            )
        } else {
            None
        };

        let reference_id_str = if self.stratum <= 1 {
            self.reference_id
                .iter()
                .take_while(|&&b| b != 0)
                .filter(|b| b.is_ascii_graphic())
                .map(|&b| b as char)
                .collect::<String>()
        } else {
            format!(
                "{}.{}.{}.{}",
                self.reference_id[0],
                self.reference_id[1],
                self.reference_id[2],
                self.reference_id[3]
            )
        };

        let t2 = Self::ntp_timestamp_to_unix_ms(&self.receive_timestamp);
        let t3 = Self::ntp_timestamp_to_unix_ms(&self.transmit_timestamp);
        let has_usable_time = t2.is_some()
            && t3.is_some()
            && self.receive_timestamp != *expected_nonce
            && self.transmit_timestamp != *expected_nonce;

        let (clock_offset_in_ms, round_trip_delay_in_ms, server_time) =
            if let (true, Some(t2_ms), Some(t3_ms)) = (has_usable_time, t2, t3) {
                let offset = ((t2_ms - t1_unix_ms) + (t3_ms - t4_unix_ms)) / 2.0;
                let delay = (t4_unix_ms - t1_unix_ms) - (t3_ms - t2_ms);
                let srv_iso = DateTime::<Utc>::from_timestamp_millis(t3_ms.round() as i64)
                    .map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true));
                (Some(offset), Some(delay), srv_iso)
            } else {
                (None, None, None)
            };

        let reference_time = Self::ntp_timestamp_to_unix_ms(&self.reference_timestamp)
            .and_then(|ms| DateTime::<Utc>::from_timestamp_millis(ms.round() as i64))
            .map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true));

        let is_synchronized = (1..=15).contains(&self.stratum)
            && self.leap_indicator != NtpLeapIndicator::Unsynchronized
            && has_usable_time;

        let root_delay_in_ms = if self.stratum > 0 {
            Some((f64::from(self.root_delay_raw) / 65536.0) * 1000.0)
        } else {
            None
        };
        let root_dispersion_in_ms = if self.stratum > 0 {
            Some((f64::from(self.root_dispersion_raw) / 65536.0) * 1000.0)
        } else {
            None
        };

        NtpMonitorResponse {
            is_online: true,
            is_synchronized,
            response_time_in_ms,
            failure_cause: String::new(),
            is_timeout: Some(false),
            request_failed_details: None,
            server_address: Some(server_address),
            port: Some(port),
            dns_lookup_in_ms,
            version: Some(self.version),
            leap_indicator: Some(self.leap_indicator),
            stratum: Some(self.stratum),
            kiss_code,
            reference_id: Some(reference_id_str),
            poll_interval_in_seconds: Some(2f64.powi(i32::from(self.poll))),
            precision_in_ms: Some(2f64.powi(i32::from(self.precision)) * 1000.0),
            root_delay_in_ms,
            root_dispersion_in_ms,
            reference_time,
            server_time,
            clock_offset_in_ms,
            round_trip_delay_in_ms,
            probe_attempts: None,
            total_attempts: Some(1),
        }
    }
}

/// Executes a live UDP SNTP v4 query against `host:port` (default 123).
pub async fn check_ntp(host: &str, port: u16, timeout: Duration) -> NtpMonitorResponse {
    let (target_addr, dns_ms) = if let Ok(ip) = host.parse::<IpAddr>() {
        (SocketAddr::new(ip, port), None)
    } else {
        let dns_start = Instant::now();
        match tokio::time::timeout(timeout, lookup_host((host, port))).await {
            Ok(Ok(mut iter)) => match iter.next() {
                Some(sa) => (sa, Some(dns_start.elapsed().as_secs_f64() * 1000.0)),
                None => {
                    return ntp_error_response(
                        format!("DNS returned no addresses for '{host}'"),
                        false,
                        RequestFailedPhase::DnsResolution,
                    );
                }
            },
            Ok(Err(e)) => {
                return ntp_error_response(
                    format!("DNS resolution failed for '{host}': {e}"),
                    false,
                    RequestFailedPhase::DnsResolution,
                );
            }
            Err(_) => {
                return ntp_error_response(
                    format!("DNS resolution timed out for '{host}'"),
                    true,
                    RequestFailedPhase::RequestTimeout,
                );
            }
        }
    };

    let bind_addr = if target_addr.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = match UdpSocket::bind(bind_addr).await {
        Ok(s) => s,
        Err(e) => {
            return ntp_error_response(
                format!("UDP bind failed: {e}"),
                false,
                RequestFailedPhase::NetworkError,
            );
        }
    };

    let nonce = NtpPacket::random_transmit_nonce();
    let req_bytes = NtpPacket::build_client_request(nonce);
    let t1_ms = Utc::now().timestamp_millis() as f64;
    let send_start = Instant::now();

    if let Err(e) = socket.send_to(&req_bytes, target_addr).await {
        return ntp_error_response(
            format!("UDP send failed: {e}"),
            false,
            RequestFailedPhase::NetworkError,
        );
    }

    let deadline = Instant::now() + timeout;
    let mut recv_buf = [0u8; 256];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return ntp_error_response(
                format!("NTP server {target_addr} did not reply within timeout"),
                true,
                RequestFailedPhase::RequestTimeout,
            );
        }
        match tokio::time::timeout(remaining, socket.recv_from(&mut recv_buf)).await {
            Ok(Ok((len, _src))) => {
                let t4_ms = Utc::now().timestamp_millis() as f64;
                let rtt_ms = send_start.elapsed().as_secs_f64() * 1000.0;
                if let Ok(reply) = NtpPacket::parse_server_reply(&recv_buf[..len], &nonce) {
                    return reply.evaluate(
                        &nonce,
                        t1_ms,
                        t4_ms,
                        rtt_ms,
                        target_addr.ip().to_string(),
                        port,
                        dns_ms,
                    );
                }
                // Ignore stale/spoofed datagrams and keep waiting until deadline
            }
            Ok(Err(e)) => {
                return ntp_error_response(
                    format!("UDP recv failed: {e}"),
                    false,
                    RequestFailedPhase::NetworkError,
                );
            }
            Err(_) => {
                return ntp_error_response(
                    format!("NTP server {target_addr} timed out"),
                    true,
                    RequestFailedPhase::RequestTimeout,
                );
            }
        }
    }
}

fn ntp_error_response(
    cause: String,
    is_timeout: bool,
    phase: RequestFailedPhase,
) -> NtpMonitorResponse {
    NtpMonitorResponse {
        is_online: false,
        is_synchronized: false,
        response_time_in_ms: 0.0,
        failure_cause: cause.clone(),
        is_timeout: Some(is_timeout),
        request_failed_details: Some(RequestFailedDetails {
            failed_phase: phase,
            error_code: None,
            error_description: cause,
            raw_error_message: None,
        }),
        server_address: None,
        port: None,
        dns_lookup_in_ms: None,
        version: None,
        leap_indicator: None,
        stratum: None,
        kiss_code: None,
        reference_id: None,
        poll_interval_in_seconds: None,
        precision_in_ms: None,
        root_delay_in_ms: None,
        root_dispersion_in_ms: None,
        reference_time: None,
        server_time: None,
        clock_offset_in_ms: None,
        round_trip_delay_in_ms: None,
        probe_attempts: None,
        total_attempts: Some(1),
    }
}

// ---------------------------------------------------------------------------
// NetworkPathMonitor (bounded concurrent DNS + traceroute diagnostics)
// ---------------------------------------------------------------------------

/// Bounded concurrent DNS + traceroute path diagnostics runner.
#[derive(Debug, Clone)]
pub struct NetworkPathMonitor {
    concurrency_sem: Arc<Semaphore>,
}

impl NetworkPathMonitor {
    /// Creates a new `NetworkPathMonitor` bounded to `max_concurrent_traces`.
    pub fn new(max_concurrent_traces: usize) -> Self {
        Self {
            concurrency_sem: Arc::new(Semaphore::new(max_concurrent_traces.max(1))),
        }
    }

    /// Runs a DNS lookup and optional traceroute diagnostic for `destination`.
    pub async fn diagnose(
        &self,
        destination: &str,
        run_traceroute: bool,
        timeout: Duration,
    ) -> NetworkPathTrace {
        let _permit = self.concurrency_sem.acquire().await.ok();
        let dns_start = Instant::now();
        let dns_lookup = if let Ok(ip) = destination.parse::<IpAddr>() {
            DnsLookupResult {
                host_name: destination.to_string(),
                resolved_addresses: vec![ip.to_string()],
                resolved_in_ms: 0.0,
                is_success: true,
                error_message: None,
            }
        } else {
            match tokio::time::timeout(timeout, lookup_host((destination, 80))).await {
                Ok(Ok(addrs)) => {
                    let mut ips: Vec<String> = Vec::new();
                    for sa in addrs {
                        let s = sa.ip().to_string();
                        if !ips.contains(&s) {
                            ips.push(s);
                        }
                    }
                    DnsLookupResult {
                        host_name: destination.to_string(),
                        is_success: !ips.is_empty(),
                        error_message: if ips.is_empty() {
                            Some("DNS returned no addresses".to_string())
                        } else {
                            None
                        },
                        resolved_addresses: ips,
                        resolved_in_ms: dns_start.elapsed().as_secs_f64() * 1000.0,
                    }
                }
                Ok(Err(e)) => DnsLookupResult {
                    host_name: destination.to_string(),
                    resolved_addresses: Vec::new(),
                    resolved_in_ms: dns_start.elapsed().as_secs_f64() * 1000.0,
                    is_success: false,
                    error_message: Some(e.to_string()),
                },
                Err(_) => DnsLookupResult {
                    host_name: destination.to_string(),
                    resolved_addresses: Vec::new(),
                    resolved_in_ms: dns_start.elapsed().as_secs_f64() * 1000.0,
                    is_success: false,
                    error_message: Some("DNS lookup timed out".to_string()),
                },
            }
        };

        let trace_route = if run_traceroute && dns_lookup.is_success {
            let dest_ip = dns_lookup
                .resolved_addresses
                .first()
                .cloned()
                .unwrap_or_else(|| destination.to_string());
            let out = tokio::time::timeout(
                timeout,
                tokio::process::Command::new("traceroute")
                    .arg("-n")
                    .arg("-m")
                    .arg("15")
                    .arg("-w")
                    .arg("1")
                    .arg(&dest_ip)
                    .output(),
            )
            .await;
            match out {
                Ok(Ok(cmd_out)) => Some(parse_traceroute_output(
                    &String::from_utf8_lossy(&cmd_out.stdout),
                    &dest_ip,
                    Some(destination.to_string()),
                )),
                _ => None,
            }
        } else {
            None
        };

        NetworkPathTrace {
            dns_lookup: Some(dns_lookup),
            trace_route,
            timestamp: Utc::now(),
        }
    }
}

/// Parses standard numeric `traceroute -n` output into a structured `TraceRoute`.
pub fn parse_traceroute_output(
    stdout: &str,
    destination_address: &str,
    destination_host_name: Option<String>,
) -> TraceRoute {
    let mut hops = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("traceroute") {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let Some(hop_num) = tokens.first().and_then(|t| t.parse::<u32>().ok()) else {
            continue;
        };
        let rest = &tokens[1..];
        if rest.is_empty() || rest.iter().all(|&t| t == "*") {
            hops.push(TraceRouteHop {
                hop_number: hop_num,
                address: None,
                host_name: None,
                round_trip_time_in_ms: None,
                is_timeout: true,
            });
            continue;
        }
        let addr = rest
            .iter()
            .find(|&&t| t.parse::<IpAddr>().is_ok())
            .map(|s| (*s).to_string());
        let rtt = rest.windows(2).find_map(|w| {
            if w[1].eq_ignore_ascii_case("ms") {
                w[0].parse::<f64>().ok()
            } else {
                None
            }
        });
        hops.push(TraceRouteHop {
            hop_number: hop_num,
            address: addr,
            host_name: None,
            round_trip_time_in_ms: rtt,
            is_timeout: false,
        });
    }

    let is_complete = hops
        .iter()
        .any(|h| h.address.as_deref() == Some(destination_address));
    let failed_hop = if is_complete {
        None
    } else {
        hops.iter()
            .rev()
            .find(|h| h.is_timeout)
            .map(|h| h.hop_number)
    };
    let failure_message = if is_complete {
        None
    } else {
        Some(format!("traceroute did not reach {destination_address}"))
    };

    TraceRoute {
        total_hops: hops.len(),
        hops,
        destination_address: destination_address.to_string(),
        destination_host_name,
        is_complete,
        failed_hop,
        failure_message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn port_ping_ntp_and_network_path_monitors() -> Result<(), Box<dyn std::error::Error>> {
        // 1. PortMonitor against local TCP listener & closed port
        let tcp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = tcp_listener.local_addr()?.port();
        let ok = check_port("127.0.0.1", port, Duration::from_secs(2), 1).await;
        assert!(ok.is_online);
        assert!(ok.port_timings.dns_lookup_in_ms.is_none());
        assert!(ok.port_timings.tcp_connect_in_ms.is_some());

        // Hostname resolution captures dnsLookupInMs
        let ok_host = check_port("localhost", port, Duration::from_secs(2), 0).await;
        assert!(ok_host.is_online);
        assert!(ok_host.port_timings.dns_lookup_in_ms.is_some());

        drop(tcp_listener);
        let closed = check_port("127.0.0.1", 1, Duration::from_millis(500), 1).await;
        assert!(!closed.is_online);
        assert_eq!(closed.total_attempts, 2);

        // 2. PingMonitor TCP fallback when ICMP disabled
        let fallback_listener = TcpListener::bind("127.0.0.1:0").await?;
        let fb_port = fallback_listener.local_addr()?.port();
        let fb = check_ping("127.0.0.1", 3, Duration::from_secs(2), false, fb_port).await;
        assert!(fb.is_online);
        assert!(fb.ping_response.is_none());
        let fb_meta = fb.ping_fallback.ok_or("missing pingFallback")?;
        assert_eq!(fb_meta.port, fb_port);
        assert_eq!(fb_meta.cause, PingFallbackCause::NoIcmpOnProbe);

        // Ping sample math & stdout parser
        let parsed_rtts = parse_ping_stdout_rtts(
            "64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=10.0 ms\n64 bytes from 1.1.1.1: icmp_seq=2 ttl=57 time=20.0 ms\n",
        );
        assert_eq!(parsed_rtts, vec![10.0, 20.0]);
        let stats = summarize_icmp_samples(3, &parsed_rtts);
        assert_eq!(stats.packets_sent, 3);
        assert_eq!(stats.packets_received, 2);
        assert!((stats.avg_round_trip_time_in_ms.unwrap_or(0.0) - 15.0).abs() < 0.01);
        assert!((stats.jitter_in_ms.unwrap_or(0.0) - 5.0).abs() < 0.01);
        assert_eq!(summarize_icmp_samples(2, &[]).packet_loss_percent, 100.0);

        // 3. Live UDP SNTP v4 server exchange
        let ntp_server = UdpSocket::bind("127.0.0.1:0").await?;
        let ntp_port = ntp_server.local_addr()?.port();
        let server_task = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((len, peer)) = ntp_server.recv_from(&mut buf).await {
                if len >= NTP_PACKET_LENGTH {
                    let mut reply = [0u8; NTP_PACKET_LENGTH];
                    reply[0] = (4 << 3) | NTP_MODE_SERVER;
                    reply[1] = 1; // Stratum 1
                    reply[2] = 6; // Poll 2^6 = 64s
                    reply[3] = (-20i8) as u8;
                    reply[12..16].copy_from_slice(b"GPS\0");
                    let now_ms = Utc::now().timestamp_millis() + 25; // Server 25ms ahead
                    let ntp_now = NtpPacket::unix_ms_to_ntp_timestamp(now_ms);
                    reply[16..24].copy_from_slice(&ntp_now);
                    reply[24..32].copy_from_slice(&buf[40..48]); // echo client transmit nonce
                    reply[32..40].copy_from_slice(&ntp_now);
                    reply[40..48].copy_from_slice(&ntp_now);
                    let _ = ntp_server.send_to(&reply, peer).await;
                }
            }
        });
        let ntp_res = check_ntp("127.0.0.1", ntp_port, Duration::from_secs(2)).await;
        let _ = server_task.await;
        assert!(ntp_res.is_online);
        assert!(ntp_res.is_synchronized);
        assert_eq!(ntp_res.stratum, Some(1));
        assert_eq!(ntp_res.reference_id.as_deref(), Some("GPS"));
        assert_eq!(ntp_res.leap_indicator, Some(NtpLeapIndicator::NoWarning));
        assert!(ntp_res.clock_offset_in_ms.is_some());
        assert!(ntp_res.round_trip_delay_in_ms.is_some());

        // NTP packet error cases & Kiss-o'-Death
        let nonce = [1, 2, 3, 4, 5, 6, 7, 8];
        assert!(matches!(
            NtpPacket::parse_server_reply(&[0u8; 10], &nonce),
            Err(NtpError::TooShort(10))
        ));
        let mut bad_mode = [0u8; 48];
        bad_mode[0] = (4 << 3) | NTP_MODE_CLIENT;
        assert!(matches!(
            NtpPacket::parse_server_reply(&bad_mode, &nonce),
            Err(NtpError::UnexpectedMode(3))
        ));
        let mut bad_ver = [0u8; 48];
        bad_ver[0] = (5 << 3) | NTP_MODE_SERVER;
        assert!(matches!(
            NtpPacket::parse_server_reply(&bad_ver, &nonce),
            Err(NtpError::UnsupportedVersion(5))
        ));
        let mut wrong_origin = [0u8; 48];
        wrong_origin[0] = (4 << 3) | NTP_MODE_SERVER;
        assert!(matches!(
            NtpPacket::parse_server_reply(&wrong_origin, &nonce),
            Err(NtpError::OriginMismatch)
        ));
        let mut kod = [0u8; 48];
        kod[0] = (3 << 6) | (4 << 3) | NTP_MODE_SERVER;
        kod[1] = 0; // stratum 0 KoD
        kod[12..16].copy_from_slice(b"RATE");
        kod[24..32].copy_from_slice(&nonce);
        let parsed_kod = NtpPacket::parse_server_reply(&kod, &nonce)?;
        let kod_res =
            parsed_kod.evaluate(&nonce, 1000.0, 1010.0, 10.0, "1.2.3.4".into(), 123, None);
        assert!(kod_res.is_online);
        assert!(!kod_res.is_synchronized);
        assert_eq!(kod_res.kiss_code.as_deref(), Some("RATE"));

        // 4. NetworkPathMonitor & traceroute parser
        let path_mon = NetworkPathMonitor::new(2);
        let trace = path_mon
            .diagnose("127.0.0.1", false, Duration::from_secs(1))
            .await;
        assert!(trace.dns_lookup.as_ref().is_some_and(|d| d.is_success));

        let parsed_tr = parse_traceroute_output(
            "traceroute to 8.8.8.8 (8.8.8.8), 15 hops max\n 1  10.0.0.1  1.123 ms  1.200 ms\n 2  * * *\n 3  8.8.8.8  12.5 ms\n",
            "8.8.8.8",
            Some("dns.google".to_string()),
        );
        assert!(parsed_tr.is_complete);
        assert_eq!(parsed_tr.total_hops, 3);
        assert!(parsed_tr.hops[1].is_timeout);
        assert_eq!(parsed_tr.hops[2].round_trip_time_in_ms, Some(12.5));

        let incomplete_tr = parse_traceroute_output(
            " 1  10.0.0.1  1.0 ms\nnot-a-hop line\n 2  * * *\n",
            "8.8.8.8",
            None,
        );
        assert!(!incomplete_tr.is_complete);
        assert_eq!(incomplete_tr.failed_hop, Some(2));
        Ok(())
    }

    #[tokio::test]
    async fn network_monitors_cover_dns_errors_timeouts_era1_and_path_diagnostics(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // PortMonitor: DNS failure with retry + zero-duration DNS timeout + zero-duration TCP timeout
        let bad_dns = check_port(
            "definitely-nonexistent-host.invalid",
            80,
            Duration::from_millis(500),
            1,
        )
        .await;
        assert!(!bad_dns.is_online);
        assert_eq!(bad_dns.total_attempts, 2);
        assert_eq!(
            bad_dns
                .request_failed_details
                .as_ref()
                .map(|d| d.failed_phase),
            Some(RequestFailedPhase::DnsResolution)
        );

        let dns_timeout = check_port("localhost", 80, Duration::ZERO, 0).await;
        assert!(!dns_timeout.is_online);

        let tcp_timeout = check_port("127.0.0.1", 1, Duration::ZERO, 1).await;
        assert!(!tcp_timeout.is_online);
        assert_eq!(tcp_timeout.total_attempts, 2);

        // PingMonitor with icmp_enabled=true on localhost (native ICMP or fallback) + invalid host
        let native_ping = check_ping("127.0.0.1", 1, Duration::from_secs(2), true, 80).await;
        assert!(native_ping.ping_response.is_some() || native_ping.ping_fallback.is_some());

        let bad_ping = check_ping(
            "definitely-nonexistent-host.invalid",
            1,
            Duration::from_secs(1),
            true,
            1,
        )
        .await;
        assert!(!bad_ping.is_online);

        // NtpPacket: Era 1 timestamp (MSB=0, year > 2036) & Stratum 2 IPv4 referenceId
        let era1_ms = NtpPacket::ntp_timestamp_to_unix_ms(&[0x00, 0x00, 0x00, 0x10, 0, 0, 0, 0]);
        assert!(era1_ms.is_some_and(|ms| ms > 2_000_000_000_000.0));
        assert!(NtpPacket::ntp_timestamp_to_unix_ms(&[0u8; 8]).is_none());

        let nonce = [9u8; 8];
        let mut s2 = [0u8; 48];
        s2[0] = (4 << 3) | NTP_MODE_SERVER;
        s2[1] = 2; // Stratum 2 -> IPv4 refId
        s2[12..16].copy_from_slice(&[10, 20, 30, 40]);
        s2[24..32].copy_from_slice(&nonce);
        let ts = NtpPacket::unix_ms_to_ntp_timestamp(Utc::now().timestamp_millis());
        s2[32..40].copy_from_slice(&ts);
        s2[40..48].copy_from_slice(&ts);
        let parsed_s2 = NtpPacket::parse_server_reply(&s2, &nonce)?;
        let eval_s2 =
            parsed_s2.evaluate(&nonce, 1000.0, 1005.0, 5.0, "127.0.0.1".into(), 123, None);
        assert_eq!(eval_s2.reference_id.as_deref(), Some("10.20.30.40"));

        // check_ntp: DNS error, DNS zero-timeout, localhost success, spoofed packet + silent UDP timeout
        let ntp_bad_dns = check_ntp(
            "definitely-nonexistent-host.invalid",
            123,
            Duration::from_millis(500),
        )
        .await;
        assert!(!ntp_bad_dns.is_online);

        let ntp_dns_to = check_ntp("localhost", 123, Duration::ZERO).await;
        assert!(!ntp_dns_to.is_online);

        let silent_udp = UdpSocket::bind("127.0.0.1:0").await?;
        let silent_port = silent_udp.local_addr()?.port();
        let spoof_task = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((_n, peer)) = silent_udp.recv_from(&mut buf).await {
                // Send invalid short datagram so client ignores it and eventually times out
                let _ = silent_udp.send_to(&[0u8; 10], peer).await;
            }
        });
        let ntp_to = check_ntp("127.0.0.1", silent_port, Duration::from_millis(60)).await;
        let _ = spoof_task.await;
        assert!(!ntp_to.is_online);
        assert_eq!(ntp_to.is_timeout, Some(true));

        let ntp_localhost_srv = UdpSocket::bind("127.0.0.1:0").await?;
        let ntp_lh_port = ntp_localhost_srv.local_addr()?.port();
        let lh_task = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((n, peer)) = ntp_localhost_srv.recv_from(&mut buf).await {
                if n >= 48 {
                    let mut reply = [0u8; 48];
                    reply[0] = (4 << 3) | NTP_MODE_SERVER;
                    reply[1] = 2;
                    reply[24..32].copy_from_slice(&buf[40..48]);
                    let now_ts = NtpPacket::unix_ms_to_ntp_timestamp(Utc::now().timestamp_millis());
                    reply[32..40].copy_from_slice(&now_ts);
                    reply[40..48].copy_from_slice(&now_ts);
                    let _ = ntp_localhost_srv.send_to(&reply, peer).await;
                }
            }
        });
        let ntp_lh = check_ntp("localhost", ntp_lh_port, Duration::from_secs(2)).await;
        let _ = lh_task.await;
        assert!(ntp_lh.is_online);
        assert!(ntp_lh.dns_lookup_in_ms.is_some());

        // NetworkPathMonitor: hostname lookup, DNS failure, zero timeout, and run_traceroute=true
        let path_mon = NetworkPathMonitor::new(2);
        let lh_trace = path_mon
            .diagnose("localhost", false, Duration::from_secs(2))
            .await;
        assert!(lh_trace.dns_lookup.as_ref().is_some_and(|d| d.is_success));

        let err_trace = path_mon
            .diagnose(
                "definitely-nonexistent-host.invalid",
                false,
                Duration::from_millis(500),
            )
            .await;
        assert!(err_trace.dns_lookup.as_ref().is_some_and(|d| !d.is_success));

        let to_trace = path_mon.diagnose("localhost", false, Duration::ZERO).await;
        assert!(to_trace.dns_lookup.is_some());

        let tr_trace = path_mon
            .diagnose("127.0.0.1", true, Duration::from_millis(500))
            .await;
        assert!(tr_trace.dns_lookup.as_ref().is_some_and(|d| d.is_success));

        // classify_ping_output branches: permission denied -> None (triggers TCP fallback), 100% loss, stderr error
        assert!(classify_ping_output(
            "1.1.1.1",
            1,
            false,
            "",
            "ping: socket: Operation not permitted"
        )
        .is_none());
        let loss = classify_ping_output("1.1.1.1", 2, false, "0 received", "").ok_or("loss")?;
        assert!(
            !loss.is_online && loss.is_timeout && loss.failure_cause.contains("100% packet loss")
        );
        let stderr_err = classify_ping_output("bad", 1, false, "", "Name or service not known")
            .ok_or("stderr")?;
        assert!(!stderr_err.is_online && stderr_err.failure_cause.contains("Name or service"));
        assert!(parse_ping_stdout_rtts("time=NaN ms\ntime=-1 ms\n").is_empty());

        // IPv6 check_ntp against silent IPv6 loopback UDP socket (covers bind "[::]:0")
        if let Ok(v6_sock) = UdpSocket::bind("[::1]:0").await {
            let v6_port = v6_sock.local_addr()?.port();
            let v6_ntp = check_ntp("::1", v6_port, Duration::from_millis(30)).await;
            assert!(!v6_ntp.is_online);
        }

        // TEST-NET-1 port connect timeout (or immediate network error if unroutable)
        let tn = check_port("192.0.2.1", 81, Duration::from_millis(25), 1).await;
        assert!(!tn.is_online);
        Ok(())
    }
}
