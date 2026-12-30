//! RMON alarm traps: how a switch's own thresholds arrive (`RmonAlarmTrap.ts`).
//!
//! A port-monitor policy of a Cisco MDS switch ("credit loss above 1 in 60 seconds on every
//! F-port") is an RMON alarm on the switch, and a counter that crosses its threshold is sent as an
//! RMON alarm trap: RMON-MIB's for a 32-bit counter, HC-ALARM-MIB's or Cisco's own for a 64-bit one
//! such as credit loss. Each carries the OID of the counter, which ends in the index of the port,
//! its value and its thresholds.

use crate::snmp_trap::{interface_index, trap_oid_of, value_of, varbinds_of, without_leading_dot};
use serde_json::Value;

/// A kind of alarm trap: its two OIDs, and the table its varbinds are of.
struct Family {
    rising: &'static str,
    falling: &'static str,
    table: &'static str,
    /// The column of each threshold, and that of its high 32 bits where a table splits it.
    rising_threshold: (&'static str, Option<&'static str>),
    falling_threshold: (&'static str, Option<&'static str>),
}

const FAMILIES: [Family; 3] = [
    // RMON-MIB risingAlarm and fallingAlarm.
    Family {
        rising: "1.3.6.1.2.1.16.0.1",
        falling: "1.3.6.1.2.1.16.0.2",
        table: "1.3.6.1.2.1.16.3.1.1",
        rising_threshold: ("7", None),
        falling_threshold: ("8", None),
    },
    // HC-ALARM-MIB hcRisingAlarm and hcFallingAlarm.
    Family {
        rising: "1.3.6.1.2.1.16.29.2.0.1",
        falling: "1.3.6.1.2.1.16.29.2.0.2",
        table: "1.3.6.1.2.1.16.29.1.1.1.1",
        rising_threshold: ("8", Some("9")),
        falling_threshold: ("11", Some("12")),
    },
    // CISCO-HC-ALARM-MIB cHcRisingAlarm and cHcFallingAlarm.
    Family {
        rising: "1.3.6.1.4.1.9.10.93.2.0.1",
        falling: "1.3.6.1.4.1.9.10.93.2.0.2",
        table: "1.3.6.1.4.1.9.10.93.1.1.1.1",
        rising_threshold: ("8", Some("9")),
        falling_threshold: ("11", Some("12")),
    },
];

/// The counters of a port that an alarm watches, by the OID of their column.
const PORT_COUNTERS: [(&str, &str); 30] = [
    // CISCO-FC-FE-MIB fcIfErrorEntry.
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.1", "Link failures"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.2", "Loss of sync"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.3", "Loss of signal"),
    (
        "1.3.6.1.4.1.9.9.289.1.2.1.1.4",
        "Primitive sequence protocol errors",
    ),
    (
        "1.3.6.1.4.1.9.9.289.1.2.1.1.5",
        "Invalid transmission words",
    ),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.6", "Invalid CRCs"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.9", "Link resets received"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.10", "Link resets sent"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.15", "TX wait"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.26", "Frames discarded"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.28", "TX credit not available"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.35", "Timeout discards"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.36", "TX discards"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.37", "Credit loss"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.39", "RX credit not available"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.40", "TX credit not available"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.41", "RX credit not available"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.44", "Slow port"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.46", "State changes"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.47", "TX wait"),
    ("1.3.6.1.4.1.9.9.289.1.2.1.1.48", "RX wait"),
    // CISCO-FC-FE-MIB fcIfC3AccountingEntry.
    ("1.3.6.1.4.1.9.9.289.1.2.3.1.5", "Class 3 discards"),
    // IF-MIB ifEntry and ifXEntry.
    ("1.3.6.1.2.1.2.2.1.10", "Inbound octets"),
    ("1.3.6.1.2.1.2.2.1.13", "Inbound discards"),
    ("1.3.6.1.2.1.2.2.1.14", "Inbound errors"),
    ("1.3.6.1.2.1.2.2.1.16", "Outbound octets"),
    ("1.3.6.1.2.1.2.2.1.19", "Outbound discards"),
    ("1.3.6.1.2.1.2.2.1.20", "Outbound errors"),
    ("1.3.6.1.2.1.31.1.1.1.6", "Inbound octets"),
    ("1.3.6.1.2.1.31.1.1.1.10", "Outbound octets"),
];

/// The counters of CISCO-FC-FE-MIB, those of the Fibre Channel ports of an MDS.
const CISCO_FC_COUNTERS: &str = "1.3.6.1.4.1.9.9.289.";

/// An RMON alarm. Everything but its direction is there when the switch sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RmonAlarm {
    is_rising: bool,
    variable_oid: Option<String>,
    counter_name: Option<&'static str>,
    pub(crate) interface_index: Option<u32>,
    pub value: Option<String>,
    pub threshold: Option<String>,
}

impl RmonAlarm {
    /// The alarm that a trap reports, or `None` for any other trap.
    pub fn of(trap: &Value) -> Option<Self> {
        let trap_oid = trap_oid_of(trap)?;
        let is_alarm = |family: &&Family| [family.rising, family.falling].contains(&trap_oid);
        let family = FAMILIES.iter().find(is_alarm)?;
        let is_rising = trap_oid == family.rising;
        let (low, high) = if is_rising {
            family.rising_threshold
        } else {
            family.falling_threshold
        };
        let varbinds = varbinds_of(trap);
        let column = |number: &str| {
            let value = value_of(varbinds, &format!("{}.{number}", family.table));
            (!value.is_empty()).then_some(value)
        };
        let variable_oid = column("3").map(|oid| without_leading_dot(&oid).to_string());
        let counter = variable_oid.as_deref().and_then(port_counter);
        Some(Self {
            is_rising,
            counter_name: counter.map(|(name, _)| name),
            interface_index: counter.and_then(|(_, index)| index),
            value: column("5"),
            threshold: column(low).map(|low| with_high_half(low, high.and_then(column))),
            variable_oid,
        })
    }

    pub fn direction(&self) -> &'static str {
        if self.is_rising {
            "rising"
        } else {
            "falling"
        }
    }

    /// The counter that crossed its threshold: its name, or its OID when OneUptime knows none.
    pub fn counter(&self) -> Option<&str> {
        self.counter_name.or(self.variable_oid.as_deref())
    }

    /// The name of the alarm's port when the walk of its device has given it none: for a Fibre
    /// Channel counter of Cisco's by the numbering of an MDS, else `ifIndex N`.
    pub(crate) fn unnamed_interface(&self) -> Option<String> {
        let index = self.interface_index?;
        let oid = self.variable_oid.as_deref().unwrap_or_default();
        let is_of_fibre_channel = oid.starts_with(CISCO_FC_COUNTERS);
        let numbered = is_of_fibre_channel.then(|| mds_interface_name(index));
        let numbered = numbered.flatten();
        Some(numbered.unwrap_or_else(|| format!("ifIndex {index}")))
    }

    /// The alarm in words: `Credit loss on fc1/5 rose past its threshold (value 3, threshold 1)`.
    /// `interface` is the name of its port, or nothing.
    pub fn describe(&self, interface: &str) -> String {
        let mut text = self.counter().unwrap_or("An RMON alarm").to_string();
        if !interface.is_empty() {
            text.push_str(&format!(" on {interface}"));
        }
        text.push_str(if self.is_rising {
            " rose past its threshold"
        } else {
            " fell back below its threshold"
        });
        let value = self.value.iter().map(|value| format!("value {value}"));
        let threshold = self.threshold.iter();
        let threshold = threshold.map(|threshold| format!("threshold {threshold}"));
        let facts: Vec<String> = value.chain(threshold).collect();
        if !facts.is_empty() {
            text.push_str(&format!(" ({})", facts.join(", ")));
        }
        text
    }
}

/// The counter of a port that `oid` names, and the port's index that it ends in.
fn port_counter(oid: &str) -> Option<(&'static str, Option<u32>)> {
    let (column, index) = oid.rsplit_once('.')?;
    let &(_, name) = PORT_COUNTERS.iter().find(|(known, _)| *known == column)?;
    Some((name, interface_index(index)))
}

/// A threshold with its high 32 bits, where the table sends them apart.
fn with_high_half(low: String, high: Option<String>) -> String {
    let high = high.and_then(|high| high.parse::<u32>().ok());
    match (low.parse::<u32>(), high) {
        (Ok(low), Some(high)) => ((u64::from(high) << 32) | u64::from(low)).to_string(),
        _ => low,
    }
}

/// How NX-OS numbers the Fibre Channel ports of an MDS: fc1/1 is 0x1000000, each next port 0x1000
/// more, 128 ports to a slot; port-channel N is 0x4000000 + N - 1, up to 256.
fn mds_interface_name(index: u32) -> Option<String> {
    const FIRST_PORT: u32 = 0x100_0000;
    const PORTS_END: u32 = 0x200_0000;
    const FIRST_PORT_CHANNEL: u32 = 0x400_0000;
    if (FIRST_PORT..PORTS_END).contains(&index) && index.is_multiple_of(0x1000) {
        let port = (index - FIRST_PORT) / 0x1000;
        return Some(format!("fc{}/{}", port / 128 + 1, port % 128 + 1));
    }
    let channel = index.checked_sub(FIRST_PORT_CHANNEL)?;
    (channel < 256).then(|| format!("port-channel{}", channel + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snmp_trap::{snmp_trap_interface_index, snmp_trap_interface_label};
    use serde_json::json;

    const FC_ERRORS: &str = "1.3.6.1.4.1.9.9.289.1.2.1.1";
    const FC1_5: u32 = 0x100_4000;

    fn trap(oid: &str, varbinds: &[(&str, &str)]) -> Value {
        let varbinds: Vec<Value> = varbinds
            .iter()
            .map(|(oid, value)| json!({ "oid": oid, "value": value }))
            .collect();
        json!({ "trapOid": oid, "varbinds": varbinds })
    }

    /// What an alert says of an alarm: its counter, direction, port, value and threshold.
    fn said(trap: &Value) -> [String; 5] {
        let alarm = RmonAlarm::of(trap);
        let alarm = alarm.as_ref();
        let text = |value: Option<&str>| value.unwrap_or_default().to_string();
        [
            text(alarm.and_then(RmonAlarm::counter)),
            text(alarm.map(RmonAlarm::direction)),
            snmp_trap_interface_label(trap, None),
            text(alarm.and_then(|alarm| alarm.value.as_deref())),
            text(alarm.and_then(|alarm| alarm.threshold.as_deref())),
        ]
    }

    #[test]
    fn an_alarm_of_each_family_says_which_counter_crossed_which_threshold_on_which_port() {
        let crcs = format!("{FC_ERRORS}.6.{FC1_5}");
        let discards = format!("{FC_ERRORS}.35.{FC1_5}");
        let credit_loss = format!("{FC_ERRORS}.37.{FC1_5}");
        let rmon = [
            ("1.3.6.1.2.1.16.3.1.1.1.2", "2"),
            ("1.3.6.1.2.1.16.3.1.1.3.2", crcs.as_str()),
            ("1.3.6.1.2.1.16.3.1.1.4.2", "2"),
            ("1.3.6.1.2.1.16.3.1.1.5.2", "120"),
            ("1.3.6.1.2.1.16.3.1.1.7.2", "100"),
            ("1.3.6.1.2.1.16.3.1.1.8.2", "5"),
        ];
        let high_capacity = [
            ("1.3.6.1.2.1.16.29.1.1.1.1.3.4", credit_loss.as_str()),
            ("1.3.6.1.2.1.16.29.1.1.1.1.4.4", "2"),
            ("1.3.6.1.2.1.16.29.1.1.1.1.5.4", "3"),
            ("1.3.6.1.2.1.16.29.1.1.1.1.6.4", "2"),
            ("1.3.6.1.2.1.16.29.1.1.1.1.8.4", "1"),
            ("1.3.6.1.2.1.16.29.1.1.1.1.9.4", "0"),
            ("1.3.6.1.2.1.16.29.1.1.1.1.11.4", "7"),
            ("1.3.6.1.2.1.16.29.1.1.1.1.12.4", "1"),
        ];
        let cisco = [
            ("1.3.6.1.4.1.9.10.93.1.1.1.1.3.9", discards.as_str()),
            ("1.3.6.1.4.1.9.10.93.1.1.1.1.5.9", "40"),
            ("1.3.6.1.4.1.9.10.93.1.1.1.1.8.9", "10"),
            ("1.3.6.1.4.1.9.10.93.1.1.1.1.9.9", "2"),
            ("1.3.6.1.4.1.9.10.93.1.1.1.1.11.9", "4"),
        ];
        for (oid, varbinds, expected) in [
            (
                "1.3.6.1.2.1.16.0.1",
                &rmon[..],
                ["Invalid CRCs", "rising", "fc1/5", "120", "100"],
            ),
            (
                "1.3.6.1.2.1.16.0.2",
                &rmon,
                ["Invalid CRCs", "falling", "fc1/5", "120", "5"],
            ),
            (
                "1.3.6.1.2.1.16.29.2.0.1",
                &high_capacity,
                ["Credit loss", "rising", "fc1/5", "3", "1"],
            ),
            // The two halves of a 64-bit threshold: 2^32 + 7.
            (
                "1.3.6.1.2.1.16.29.2.0.2",
                &high_capacity,
                ["Credit loss", "falling", "fc1/5", "3", "4294967303"],
            ),
            (
                "1.3.6.1.4.1.9.10.93.2.0.1",
                &cisco,
                ["Timeout discards", "rising", "fc1/5", "40", "8589934602"],
            ),
            (
                "1.3.6.1.4.1.9.10.93.2.0.2",
                &cisco,
                ["Timeout discards", "falling", "fc1/5", "40", "4"],
            ),
        ] {
            assert_eq!(said(&trap(oid, varbinds)), expected, "{oid}");
            // As some agents write their OIDs.
            let dotted: Vec<(String, String)> = varbinds
                .iter()
                .map(|(oid, value)| (format!(".{oid}"), value.replacen("1.3.", ".1.3.", 1)))
                .collect();
            let dotted: Vec<(&str, &str)> = dotted
                .iter()
                .map(|(oid, value)| (oid.as_str(), value.as_str()))
                .collect();
            assert_eq!(said(&trap(&format!(" .{oid}"), &dotted)), expected, "{oid}");
        }
    }

    #[test]
    fn an_alarm_says_what_there_is_to_say() {
        let of = |variable: &str| {
            trap(
                "1.3.6.1.2.1.16.0.1",
                &[("1.3.6.1.2.1.16.3.1.1.3.2", variable)],
            )
        };
        let cpu = "1.3.6.1.4.1.9.9.109.1.1.1.1.7.1";
        for (trap, expected) in [
            // A counter with no name, whose last number is not that of a port.
            (of(cpu), [cpu, "rising", "", "", ""]),
            (
                of("1.3.6.1.2.1.2.2.1.14.10101"),
                ["Inbound errors", "rising", "ifIndex 10101", "", ""],
            ),
            // No index of a port: nought, and more than there are.
            (
                of("1.3.6.1.2.1.2.2.1.14.0"),
                ["Inbound errors", "rising", "", "", ""],
            ),
            (
                of("1.3.6.1.2.1.2.2.1.14.2147483648"),
                ["Inbound errors", "rising", "", "", ""],
            ),
            (trap("1.3.6.1.2.1.16.0.2", &[]), ["", "falling", "", "", ""]),
            (
                json!({ "trapOid": "1.3.6.1.2.1.16.0.2" }),
                ["", "falling", "", "", ""],
            ),
        ] {
            assert_eq!(said(&trap), expected, "{trap}");
        }
        for no_alarm in [
            "1.3.6.1.6.3.1.1.5.3",
            "1.3.6.1.2.1.16.0.3",
            "1.3.6.1.2.1.16.0.1.1",
            "",
        ] {
            assert_eq!(RmonAlarm::of(&trap(no_alarm, &[])), None, "{no_alarm}");
        }
        assert_eq!(RmonAlarm::of(&json!(null)), None);
    }

    #[test]
    fn the_port_of_an_alarm_is_the_one_its_device_was_walked_with() {
        let on = |counter: &str| {
            let variable = format!("{counter}.{FC1_5}");
            trap(
                "1.3.6.1.2.1.16.29.2.0.1",
                &[("1.3.6.1.2.1.16.29.1.1.1.1.3.4", variable.as_str())],
            )
        };
        let credit_loss = on("1.3.6.1.4.1.9.9.289.1.2.1.1.37");
        assert_eq!(snmp_trap_interface_index(&credit_loss), Some(FC1_5));
        assert_eq!(
            snmp_trap_interface_label(&credit_loss, Some(" esx13-hba0 ")),
            "esx13-hba0"
        );
        // The numbering of an MDS says nothing of another counter's port.
        let errors = on("1.3.6.1.2.1.2.2.1.14");
        assert_eq!(snmp_trap_interface_label(&errors, None), "ifIndex 16793600");
    }

    #[test]
    fn an_mds_numbers_its_ports_by_slot() {
        for (index, name) in [
            (0x100_0000, Some("fc1/1")),
            (0x100_1000, Some("fc1/2")),
            (0x100_0000 + 95 * 0x1000, Some("fc1/96")),
            (0x100_0000 + 128 * 0x1000, Some("fc2/1")),
            (0x142_8000, Some("fc9/41")),
            (0x400_0000, Some("port-channel1")),
            (0x400_0009, Some("port-channel10")),
            (0x400_00ff, Some("port-channel256")),
            (0, None),
            (0x100_0001, None),
            (0x0ff_f000, None),
            (0x200_0000, None),
            (0x400_0100, None),
        ] {
            assert_eq!(mds_interface_name(index).as_deref(), name, "{index:#x}");
        }
    }

    #[test]
    fn an_alarm_is_told_in_one_sentence() {
        let credit_loss = format!("{FC_ERRORS}.37.{FC1_5}");
        let table = "1.3.6.1.2.1.16.29.1.1.1.1";
        let [variable, value, threshold] =
            ["3", "5", "8"].map(|column| format!("{table}.{column}.4"));
        let varbinds = [
            (variable.as_str(), credit_loss.as_str()),
            (value.as_str(), "3"),
            (threshold.as_str(), "1"),
        ];
        let told = |oid: &str, varbinds: &[(&str, &str)], interface: &str| {
            RmonAlarm::of(&trap(oid, varbinds)).map(|alarm| alarm.describe(interface))
        };
        let rising = "1.3.6.1.2.1.16.29.2.0.1";
        assert_eq!(
            told(rising, &varbinds, "fc1/5").as_deref(),
            Some("Credit loss on fc1/5 rose past its threshold (value 3, threshold 1)")
        );
        assert_eq!(
            told(rising, &varbinds[..2], "").as_deref(),
            Some("Credit loss rose past its threshold (value 3)")
        );
        assert_eq!(
            told("1.3.6.1.2.1.16.29.2.0.2", &[], "").as_deref(),
            Some("An RMON alarm fell back below its threshold")
        );
    }
}
