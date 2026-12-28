//! The probe's own SNMP engine (RFC 3411): what a device signs its informs for. Many devices are
//! told its ID by hand (`snmp-server engineID remote` at Cisco) and stop getting their informs
//! through when it changes, so it is the same after a restart or an upgrade, in a new container
//! and at every replica of the probe (Node: `packages/Probe/Utils/Snmp/V3/SnmpEngine.ts`).

use crate::monitors::snmp::decode_hex_engine_id;
use chrono::{DateTime, Utc};
use rand::Rng;
use sha2::{Digest, Sha256};

/// How often the engine has started (`snmpEngineBoots`): once, for its time goes on over
/// restarts.
pub(super) const ENGINE_BOOTS: i64 = 1;
/// The largest boots and the latest time an engine can have (RFC 3414 section 2.2.2).
pub(super) const MAX_BOOTS_AND_TIME: i64 = 2_147_483_647;
/// When the engine's time began: 2020-01-01T00:00:00Z.
const TIME_BEGAN_AT: i64 = 1_577_836_800;
/// What the probes' engine IDs begin with, as those of the Node probe's SNMP library did.
const ENGINE_ID_BEGINS: [u8; 5] = [0x80, 0x00, 0xb9, 0x83, 0x80];
const ENGINE_ID_CONTINUES_FOR: usize = 12;

/// The engine ID: the one of the setting `PROBE_SNMP_ENGINE_ID`, else one made of the probe's ID.
/// Says in the log which it is, for whoever types it into a device.
pub(crate) fn engine_id(configured: Option<&str>, probe_id: Option<&str>) -> Vec<u8> {
    let configured = configured.map(str::trim).filter(|id| !id.is_empty());
    let read = configured.and_then(decode_hex_engine_id).filter(|id| {
        (5..=32).contains(&id.len())
            && !id.iter().all(|octet| *octet == 0x00)
            && !id.iter().all(|octet| *octet == 0xff)
    });
    if configured.is_some() && read.is_none() {
        tracing::error!(
            "PROBE_SNMP_ENGINE_ID is not an SNMP engine ID: it must be 5 to 32 octets of hex, not all zeros or all FF. The engine ID derived from this probe's ID is used instead."
        );
    }
    let probe_id = probe_id.map(str::trim).filter(|id| !id.is_empty());
    let (engine_id, source) = match (read, probe_id) {
        (Some(id), _) => (id, "PROBE_SNMP_ENGINE_ID"),
        (None, Some(probe_id)) => (of_probe(probe_id), "derived from this probe's ID"),
        (None, None) => (
            begun_with(&rand::thread_rng().gen::<[u8; ENGINE_ID_CONTINUES_FOR]>()),
            "random: this probe has no ID yet, so it changes at the next start",
        ),
    };
    tracing::info!(
        "SNMP trap receiver SNMPv3 engine ID: {} ({source})",
        hex::encode_upper(&engine_id)
    );
    engine_id
}

fn of_probe(probe_id: &str) -> Vec<u8> {
    let name = format!("OneUptime probe SNMP engine {}", probe_id.to_lowercase());
    begun_with(&Sha256::digest(name))
}

fn begun_with(rest: &[u8]) -> Vec<u8> {
    let rest = rest.iter().take(ENGINE_ID_CONTINUES_FOR);
    ENGINE_ID_BEGINS.iter().chain(rest).copied().collect()
}

/// The engine's time (`snmpEngineTime`) at `now`, in seconds.
pub(super) fn engine_time(now: DateTime<Utc>) -> i64 {
    (now.timestamp() - TIME_BEGAN_AT).clamp(0, MAX_BOOTS_AND_TIME)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the Node probe (18.8.0) answered: a device that knows its engine ID keeps getting its
    /// informs through.
    #[test]
    fn the_engine_id_is_the_one_the_node_probe_had() {
        const PROBE: &str = "11111111-2222-4333-8444-555555555555";
        const OF_PROBE: &str = "8000B9838036608145005D4DFE1D445DD8";
        let too_long = "80".repeat(33);
        for (configured, probe_id, expected) in [
            (None, PROBE, OF_PROBE),
            (Some("  "), PROBE, OF_PROBE),
            (
                None,
                " 3F0C2A4E-5B1D-4C8E-9A77-0D5B6E7F8A90 ",
                "8000B9838007F76B2FF81DD4BD1CF4D98C",
            ),
            (Some("0x80:00:1f:88:04:6f:6c:64"), PROBE, "80001F88046F6C64"),
            (Some(" 80001f8804 "), PROBE, "80001F8804"),
            (Some("80 00 1f 88 04"), PROBE, "80001F8804"),
            // No engine IDs: too short, too long, reserved, no hex.
            (Some("80001f88"), PROBE, OF_PROBE),
            (Some(too_long.as_str()), PROBE, OF_PROBE),
            (Some("0000000000"), PROBE, OF_PROBE),
            (Some("ffffffffff"), PROBE, OF_PROBE),
            (Some("probe-1"), PROBE, OF_PROBE),
        ] {
            let id = hex::encode_upper(engine_id(configured, Some(probe_id)));
            assert_eq!(id, expected, "{configured:?} {probe_id}");
        }
        let (one, other) = (engine_id(None, None), engine_id(None, Some(" ")));
        assert_eq!((one.len(), other.len()), (17, 17));
        assert_ne!(one, other);
    }

    #[test]
    fn the_time_goes_on_from_one_start_to_the_next() {
        let at = |seconds: i64| DateTime::from_timestamp(seconds, 999_000_000).unwrap_or_default();
        assert_eq!(engine_time(at(TIME_BEGAN_AT + 90)), 90);
        assert_eq!(engine_time(at(0)), 0);
        assert_eq!(engine_time(at(5_000_000_000)), MAX_BOOTS_AND_TIME);
    }
}
