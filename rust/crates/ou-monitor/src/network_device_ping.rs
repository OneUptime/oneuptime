//! The ping of a network device's poll, in the words its monitors, charts and incidents read.

use serde_json::{json, Map, Value};

/// Names a probe's ping of a network device as a Ping monitor's answer is named
/// (`NetworkDeviceWalkUtil.toPingMonitorResponse`). A loss the probe did not measure follows
/// from whether the ping was answered: a probe that could not ping at all lost everything. When
/// it connected to a port instead (`is_without_ping`), only whether the device answered is
/// known: figures that a probe of an older release has for that connection are not a ping's.
pub(crate) fn ping_for_monitors(ping: &Value, is_without_ping: bool) -> Value {
    let number = |key: &str| ping.get(key).filter(|value| value.is_number()).cloned();
    let is_reachable = ping.get("isOnline") == Some(&Value::Bool(true));
    let mut named = Map::new();
    if !is_without_ping {
        for key in ["packetsSent", "packetsReceived"] {
            named.insert(key.to_string(), number(key).unwrap_or_else(|| json!(0)));
        }
        let implied_loss = if is_reachable { 0 } else { 100 };
        named.insert(
            "packetLossPercent".to_string(),
            number("packetLossPercent").unwrap_or_else(|| json!(implied_loss)),
        );
        if let Some(round_trip) = number("avgRttMs") {
            named.insert("avgRoundTripTimeInMs".to_string(), round_trip);
        }
    }
    named.insert("isReachable".to_string(), json!(is_reachable));
    let cause = ping
        .get("failureCause")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cause| !is_reachable && !cause.is_empty());
    if let Some(cause) = cause {
        named.insert("failureCause".to_string(), json!(cause));
    }
    Value::Object(named)
}

/// Why a poll failed, or nothing. The walk says it best; the ping's cause counts only for a
/// device that is not reachable, as nothing is wrong with one that drops pings and is walked. Of
/// a ping that nobody sent the report itself holds the cause.
pub(crate) fn failure_cause_of_poll(report: &Value, is_online: bool) -> &str {
    let said = |pointer: &str| {
        report
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|cause| !cause.is_empty())
    };
    let of_ping = || said("/pingResponse/failureCause").or_else(|| said("/failureCause"));
    said("/snmpResponse/failureCause")
        .or_else(|| of_ping().filter(|_| !is_online))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ping_is_named_as_monitors_read_it() {
        for (reported, named) in [
            (
                json!({ "isOnline": true, "avgRttMs": 12.5, "packetLossPercent": 20,
                        "packetsSent": 5, "packetsReceived": 4, "failureCause": "late",
                        "resolvedHost": "edge.example.com", "resolvedAddress": "192.0.2.7" }),
                json!({ "isReachable": true, "avgRoundTripTimeInMs": 12.5, "packetLossPercent": 20,
                        "packetsSent": 5, "packetsReceived": 4 }),
            ),
            (
                json!({ "isOnline": true, "avgRttMs": 3 }),
                json!({ "isReachable": true, "avgRoundTripTimeInMs": 3, "packetLossPercent": 0,
                        "packetsSent": 0, "packetsReceived": 0 }),
            ),
            (
                json!({ "isOnline": false, "avgRttMs": null, "packetLossPercent": null,
                        "failureCause": " spawn ping ENOENT " }),
                json!({ "isReachable": false, "packetLossPercent": 100, "packetsSent": 0,
                        "packetsReceived": 0, "failureCause": "spawn ping ENOENT" }),
            ),
        ] {
            assert_eq!(ping_for_monitors(&reported, false), named, "{reported}");
        }
    }

    /// Issue #18715: a probe of an older release has figures for the connection it made.
    #[test]
    fn a_connection_made_in_place_of_a_ping_measures_none_of_its_figures() {
        for (reported, named) in [
            (
                json!({ "isOnline": true, "avgRttMs": 4.5, "packetLossPercent": 0,
                        "packetsSent": 1, "packetsReceived": 1 }),
                json!({ "isReachable": true }),
            ),
            (
                json!({ "isOnline": false, "avgRttMs": null, "packetLossPercent": 100,
                        "packetsSent": 1, "packetsReceived": 0, "failureCause": "it timed out" }),
                json!({ "isReachable": false, "failureCause": "it timed out" }),
            ),
            (
                json!({ "isOnline": true, "avgRttMs": null, "packetLossPercent": null }),
                json!({ "isReachable": true }),
            ),
        ] {
            assert_eq!(ping_for_monitors(&reported, true), named, "{reported}");
        }
    }

    #[test]
    fn the_cause_of_a_failed_poll_is_the_walks_before_the_pings() {
        let report = |walk: &str, ping: &str| json!({ "snmpResponse": { "failureCause": walk }, "pingResponse": { "failureCause": ping } });
        for (walk, ping, is_online, cause) in [
            ("Wrong Digest", "no reply", false, "Wrong Digest"),
            ("Wrong Digest", "", true, "Wrong Digest"),
            ("", "no reply", false, "no reply"),
            ("", "no reply", true, ""),
            ("", "", false, ""),
        ] {
            assert_eq!(
                failure_cause_of_poll(&report(walk, ping), is_online),
                cause,
                "{walk} / {ping} / {is_online}"
            );
        }
        let unsent = json!({ "failureCause": "It cannot ping." });
        assert_eq!(failure_cause_of_poll(&unsent, false), "It cannot ping.");
        assert_eq!(failure_cause_of_poll(&unsent, true), "");
    }
}
