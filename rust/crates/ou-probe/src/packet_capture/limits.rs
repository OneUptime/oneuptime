//! How long and how large a packet capture may be, as Node's
//! `Types/PacketCapture/PacketCaptureLimits.ts` says.
//!
//! Every capture stops at the FIRST of three limits - its duration, its packet count and its
//! file size. The server refuses a capture asked for past the hard maximums below, and the
//! probe holds every capture it is handed to them again (and to the lower maximums its
//! operator may set), so neither side has to trust the other to have done it.

use serde::{Deserialize, Serialize};

/// The shortest capture (`PACKET_CAPTURE_MIN_DURATION_IN_SECONDS`).
pub const PACKET_CAPTURE_MIN_DURATION_IN_SECONDS: u64 = 5;
/// The longest capture (`PACKET_CAPTURE_MAX_DURATION_IN_SECONDS`): 30 minutes.
pub const PACKET_CAPTURE_MAX_DURATION_IN_SECONDS: u64 = 30 * 60;

/// The fewest packets a capture stops after (`PACKET_CAPTURE_MIN_PACKETS`).
pub const PACKET_CAPTURE_MIN_PACKETS: u64 = 1;
/// The most packets a capture stops after (`PACKET_CAPTURE_MAX_PACKETS`).
pub const PACKET_CAPTURE_MAX_PACKETS: u64 = 1_000_000;

/// The smallest capture file limit (`PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB`).
pub const PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB: u64 = 1;
/// The largest capture file (`PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB`).
pub const PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB: u64 = 25;

/// A megabyte as the limits count it (`BYTES_IN_A_MEGABYTE`).
pub const BYTES_IN_A_MEGABYTE: u64 = 1024 * 1024;

/// The most a capture on a probe may ask for (`PacketCaptureLimits`), as the probe reports it
/// in its capability: `{ maxDurationInSeconds, maxPackets, maxFileSizeInMB }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacketCaptureLimits {
    /// The longest capture, in seconds.
    #[serde(rename = "maxDurationInSeconds")]
    pub max_duration_in_seconds: u64,
    /// The most packets a capture keeps.
    #[serde(rename = "maxPackets")]
    pub max_packets: u64,
    /// The largest capture file, in megabytes.
    #[serde(rename = "maxFileSizeInMB")]
    pub max_file_size_in_mb: u64,
}

/// The most any capture may ask for, whatever the probe allows
/// (`HARD_MAX_PACKET_CAPTURE_LIMITS`).
pub const HARD_MAX_PACKET_CAPTURE_LIMITS: PacketCaptureLimits = PacketCaptureLimits {
    max_duration_in_seconds: PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
    max_packets: PACKET_CAPTURE_MAX_PACKETS,
    max_file_size_in_mb: PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB,
};

impl PacketCaptureLimits {
    /// The maximums a capture is held to: the hard ones, lowered by these
    /// (`PacketCaptureLimitsUtil.getMaximums`). A value below its minimum is ignored, so a
    /// broken setting can never raise a maximum.
    pub fn maximums(&self) -> PacketCaptureLimits {
        PacketCaptureLimits {
            max_duration_in_seconds: lower_to(
                PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
                PACKET_CAPTURE_MIN_DURATION_IN_SECONDS,
                self.max_duration_in_seconds,
            ),
            max_packets: lower_to(
                PACKET_CAPTURE_MAX_PACKETS,
                PACKET_CAPTURE_MIN_PACKETS,
                self.max_packets,
            ),
            max_file_size_in_mb: lower_to(
                PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB,
                PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB,
                self.max_file_size_in_mb,
            ),
        }
    }
}

/// `PacketCaptureLimitsUtil.lowerTo`: `reported`, held to `hard_maximum`; the hard maximum
/// when `reported` is below `minimum`.
fn lower_to(hard_maximum: u64, minimum: u64, reported: u64) -> u64 {
    if reported < minimum {
        return hard_maximum;
    }
    reported.min(hard_maximum)
}

/// A duration in words, the way limits and errors say it: "30 seconds", "1 minute",
/// "1 minute 30 seconds", "30 minutes" (`PacketCaptureLimitsUtil.describeDuration`).
pub fn describe_duration(seconds: u64) -> String {
    let minutes = seconds / 60;
    let remainder = seconds % 60;
    let minute_text = if minutes == 1 {
        "1 minute".to_string()
    } else {
        format!("{minutes} minutes")
    };
    let second_text = if remainder == 1 {
        "1 second".to_string()
    } else {
        format!("{remainder} seconds")
    };
    if minutes == 0 {
        return second_text;
    }
    if remainder == 0 {
        return minute_text;
    }
    format!("{minute_text} {second_text}")
}

/// Megabytes as bytes (`PacketCaptureLimitsUtil.toBytes`).
pub fn to_bytes(megabytes: u64) -> u64 {
    megabytes.saturating_mul(BYTES_IN_A_MEGABYTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hard_maximums_are_node_s() {
        assert_eq!(
            HARD_MAX_PACKET_CAPTURE_LIMITS,
            PacketCaptureLimits {
                max_duration_in_seconds: 1800,
                max_packets: 1_000_000,
                max_file_size_in_mb: 25,
            }
        );
        assert_eq!(
            serde_json::to_value(HARD_MAX_PACKET_CAPTURE_LIMITS).ok(),
            Some(serde_json::json!({
                "maxDurationInSeconds": 1800,
                "maxPackets": 1_000_000,
                "maxFileSizeInMB": 25,
            }))
        );
    }

    #[test]
    fn a_probe_s_maximums_only_ever_lower_the_hard_ones() {
        let lowered = PacketCaptureLimits {
            max_duration_in_seconds: 300,
            max_packets: 1_000,
            max_file_size_in_mb: 5,
        };
        assert_eq!(lowered.maximums(), lowered);

        let raised = PacketCaptureLimits {
            max_duration_in_seconds: 99_999,
            max_packets: 99_999_999,
            max_file_size_in_mb: 999,
        };
        assert_eq!(raised.maximums(), HARD_MAX_PACKET_CAPTURE_LIMITS);

        let below_minimum = PacketCaptureLimits {
            max_duration_in_seconds: 1,
            max_packets: 0,
            max_file_size_in_mb: 0,
        };
        assert_eq!(below_minimum.maximums(), HARD_MAX_PACKET_CAPTURE_LIMITS);
    }

    #[test]
    fn durations_read_as_node_says_them() {
        assert_eq!(describe_duration(30), "30 seconds");
        assert_eq!(describe_duration(1), "1 second");
        assert_eq!(describe_duration(60), "1 minute");
        assert_eq!(describe_duration(90), "1 minute 30 seconds");
        assert_eq!(describe_duration(61), "1 minute 1 second");
        assert_eq!(describe_duration(1800), "30 minutes");
        assert_eq!(to_bytes(25), 25 * 1024 * 1024);
    }
}
