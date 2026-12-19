//! Whether this probe may capture packets, and how much, as whoever runs it decided - in the
//! probe's environment, where the dashboard cannot change it (Node's
//! `Utils/PacketCapture/PacketCaptureSettings.ts`):
//!
//! ```text
//! PROBE_PACKET_CAPTURE_ENABLED=true                  turn captures on (off by default)
//! PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS=600   lower the longest capture
//! PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB=10        lower the largest file
//! ```
//!
//! Off unless it says exactly "true": a capture records the traffic itself, so a probe never
//! starts capturing because of a typo. The maximums can only LOWER the hard ones every probe
//! holds to ([`super::limits`]); a value above them, or one that is not a number, leaves the
//! hard maximum, and one below the minimum is raised to it - with a line in the probe's log
//! either way.

use super::js::{number_from_text, whole_number_text};
use super::limits::{
    describe_duration, PacketCaptureLimits, PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
    PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB, PACKET_CAPTURE_MAX_PACKETS,
    PACKET_CAPTURE_MIN_DURATION_IN_SECONDS, PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB,
};
use ou_config::EnvSource;
use serde::{Deserialize, Serialize};

/// The switch that turns captures on.
pub const PACKET_CAPTURE_ENABLED_ENV_VAR: &str = "PROBE_PACKET_CAPTURE_ENABLED";

/// The operator's lower maximum duration, in seconds.
pub const PACKET_CAPTURE_MAX_DURATION_ENV_VAR: &str =
    "PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS";

/// The operator's lower maximum file size, in megabytes.
pub const PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR: &str = "PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB";

/// What whoever runs the probe set (`PacketCaptureSettings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacketCaptureSettings {
    /// Whether captures are on.
    pub is_enabled: bool,
    /// The most a capture on this probe may ask for.
    pub limits: PacketCaptureLimits,
    /// What the probe's log should say about values it could not use as given.
    pub warnings: Vec<String>,
}

/// Reads the settings from the probe's environment (`readPacketCaptureSettings`).
pub fn read_packet_capture_settings(env: &EnvSource) -> PacketCaptureSettings {
    let mut warnings = Vec::new();
    let is_enabled = env
        .get(PACKET_CAPTURE_ENABLED_ENV_VAR)
        .is_some_and(|raw| ou_config::js::trim(raw).to_lowercase() == "true");

    let limits = PacketCaptureLimits {
        max_duration_in_seconds: read_maximum(
            env,
            PACKET_CAPTURE_MAX_DURATION_ENV_VAR,
            PACKET_CAPTURE_MIN_DURATION_IN_SECONDS,
            PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
            &mut warnings,
        ),
        max_packets: PACKET_CAPTURE_MAX_PACKETS,
        max_file_size_in_mb: read_maximum(
            env,
            PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR,
            PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB,
            PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB,
            &mut warnings,
        ),
    };

    PacketCaptureSettings {
        is_enabled,
        limits,
        // With captures off, nothing about the maximums is worth logging.
        warnings: if is_enabled { warnings } else { Vec::new() },
    }
}

/// One of the operator's maximums (`readMaximum`): `max` when it is not set; `max`, with a
/// warning, when it is not a whole number or is above `max`; `min`, with a warning, when it is
/// below `min`.
fn read_maximum(
    env: &EnvSource,
    name: &str,
    min: u64,
    max: u64,
    warnings: &mut Vec<String>,
) -> u64 {
    let Some(raw) = env.get(name) else {
        return max;
    };
    if ou_config::js::trim(raw).is_empty() {
        return max;
    }
    let value = number_from_text(raw);
    if !value.is_finite() || value.fract() != 0.0 {
        warnings.push(format!(
            "{name}=\"{raw}\" is not a whole number, so the maximum of {max} is used."
        ));
        return max;
    }
    if value > max as f64 {
        warnings.push(format!(
            "{name}={} is above the maximum every probe holds to, so {max} is used.",
            whole_number_text(value)
        ));
        return max;
    }
    if value < min as f64 {
        warnings.push(format!(
            "{name}={} is below the minimum, so {min} is used.",
            whole_number_text(value)
        ));
        return min;
    }
    value as u64
}

/// The line the probe logs at startup, so whoever runs it can see whether captures are on
/// without opening the dashboard (`describePacketCaptureSettings`).
pub fn describe_packet_capture_settings(settings: &PacketCaptureSettings) -> String {
    if !settings.is_enabled {
        return format!(
            "Packet capture is off. Set {PACKET_CAPTURE_ENABLED_ENV_VAR}=true to let the dashboard start packet captures on this probe."
        );
    }
    format!(
        "Packet capture is on: captures of up to {} and {} MB can be started on this probe from the dashboard.",
        describe_duration(settings.limits.max_duration_in_seconds),
        settings.limits.max_file_size_in_mb
    )
}

#[cfg(test)]
mod tests {
    use super::super::limits::HARD_MAX_PACKET_CAPTURE_LIMITS;
    use super::*;

    fn read(pairs: &[(&str, &str)]) -> PacketCaptureSettings {
        read_packet_capture_settings(&EnvSource::from_pairs(pairs.iter().copied()))
    }

    fn enabled_with(pairs: &[(&str, &str)]) -> PacketCaptureSettings {
        let mut all = vec![(PACKET_CAPTURE_ENABLED_ENV_VAR, "true")];
        all.extend_from_slice(pairs);
        read(&all)
    }

    #[test]
    fn the_switch_is_named_as_the_docs_and_the_dashboard_name_it() {
        assert_eq!(
            PACKET_CAPTURE_ENABLED_ENV_VAR,
            "PROBE_PACKET_CAPTURE_ENABLED"
        );
        assert_eq!(
            PACKET_CAPTURE_MAX_DURATION_ENV_VAR,
            "PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS"
        );
        assert_eq!(
            PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR,
            "PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB"
        );
    }

    #[test]
    fn captures_are_off_unless_it_says_true() {
        assert!(!read(&[]).is_enabled);
        for value in ["", "false", "1", "yes", "on", "enabled", "truee", "t"] {
            assert!(
                !read(&[(PACKET_CAPTURE_ENABLED_ENV_VAR, value)]).is_enabled,
                "{value:?} turned captures on"
            );
        }
    }

    #[test]
    fn true_turns_them_on_whatever_its_case_or_spaces() {
        for value in ["true", "TRUE", " True "] {
            assert!(
                read(&[(PACKET_CAPTURE_ENABLED_ENV_VAR, value)]).is_enabled,
                "{value:?} left captures off"
            );
        }
    }

    #[test]
    fn none_set_the_hard_maximums_and_nothing_to_warn_about() {
        assert_eq!(
            enabled_with(&[]),
            PacketCaptureSettings {
                is_enabled: true,
                limits: HARD_MAX_PACKET_CAPTURE_LIMITS,
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_lower_duration_or_file_size_is_held_to() {
        assert_eq!(
            enabled_with(&[
                (PACKET_CAPTURE_MAX_DURATION_ENV_VAR, "600"),
                (PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR, " 5 "),
            ]),
            PacketCaptureSettings {
                is_enabled: true,
                limits: PacketCaptureLimits {
                    max_duration_in_seconds: 600,
                    max_packets: HARD_MAX_PACKET_CAPTURE_LIMITS.max_packets,
                    max_file_size_in_mb: 5,
                },
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_value_above_the_hard_maximum_can_never_raise_it_and_is_logged() {
        let read = enabled_with(&[
            (PACKET_CAPTURE_MAX_DURATION_ENV_VAR, "7200"),
            (PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR, "100"),
        ]);
        assert_eq!(read.limits, HARD_MAX_PACKET_CAPTURE_LIMITS);
        assert_eq!(
            read.warnings,
            vec![
                "PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS=7200 is above the maximum every probe holds to, so 1800 is used.",
                "PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB=100 is above the maximum every probe holds to, so 25 is used.",
            ]
        );
    }

    #[test]
    fn a_value_below_the_minimum_is_raised_to_it_and_is_logged() {
        let read = enabled_with(&[
            (PACKET_CAPTURE_MAX_DURATION_ENV_VAR, "1"),
            (PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR, "0"),
        ]);
        assert_eq!(read.limits.max_duration_in_seconds, 5);
        assert_eq!(read.limits.max_file_size_in_mb, 1);
        assert_eq!(
            read.warnings,
            vec![
                "PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS=1 is below the minimum, so 5 is used.",
                "PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB=0 is below the minimum, so 1 is used.",
            ]
        );
    }

    #[test]
    fn a_value_that_is_not_a_whole_number_leaves_the_hard_maximum_and_is_logged() {
        let read = enabled_with(&[
            (PACKET_CAPTURE_MAX_DURATION_ENV_VAR, "ten minutes"),
            (PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR, "2.5"),
        ]);
        assert_eq!(read.limits, HARD_MAX_PACKET_CAPTURE_LIMITS);
        assert_eq!(
            read.warnings,
            vec![
                "PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS=\"ten minutes\" is not a whole number, so the maximum of 1800 is used.",
                "PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB=\"2.5\" is not a whole number, so the maximum of 25 is used.",
            ]
        );
    }

    #[test]
    fn with_captures_off_nothing_about_the_maximums_is_worth_logging() {
        assert!(read(&[(PACKET_CAPTURE_MAX_DURATION_ENV_VAR, "nonsense")])
            .warnings
            .is_empty());
    }

    #[test]
    fn the_line_the_probe_logs_at_every_start() {
        assert_eq!(
            describe_packet_capture_settings(&read(&[])),
            "Packet capture is off. Set PROBE_PACKET_CAPTURE_ENABLED=true to let the dashboard start packet captures on this probe."
        );
        assert_eq!(
            describe_packet_capture_settings(&enabled_with(&[])),
            "Packet capture is on: captures of up to 30 minutes and 25 MB can be started on this probe from the dashboard."
        );
        assert_eq!(
            describe_packet_capture_settings(&enabled_with(&[
                (PACKET_CAPTURE_MAX_DURATION_ENV_VAR, "90"),
                (PACKET_CAPTURE_MAX_FILE_SIZE_ENV_VAR, "5"),
            ])),
            "Packet capture is on: captures of up to 1 minute 30 seconds and 5 MB can be started on this probe from the dashboard."
        );
    }

    /// Every language's docs quote the line a probe with captures on logs at start, so a
    /// person can tell from the log that what they set took.
    #[test]
    fn the_line_is_the_one_every_language_s_docs_quote() -> Result<(), Box<dyn std::error::Error>> {
        let line = describe_packet_capture_settings(&enabled_with(&[]));
        let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/App/FeatureSet/Docs/Content");
        let mut languages = 0;
        for language in std::fs::read_dir(&content)? {
            let page = language?.path().join("probe").join("packet-capture.md");
            let text = std::fs::read_to_string(&page)?;
            assert!(
                text.contains(&format!("`{line}`")),
                "{} does not quote {line:?}",
                page.display()
            );
            languages += 1;
        }
        assert!(
            languages >= 17,
            "only {languages} languages' docs were read"
        );
        Ok(())
    }
}
