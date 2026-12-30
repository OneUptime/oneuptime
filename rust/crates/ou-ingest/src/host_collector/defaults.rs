//! The config a host runs when no Collector Config of its project applies to it:
//! OneUptime's default for its system (Node's `HostCollectorDefaultConfig`).
//!
//! The texts are `packages/Common/Utils/HostCollector/HostCollectorDefaultConfig.ts`'s
//! output, byte for byte: the Dashboard shows that module's text as the default and starts a
//! new Collector Config from it, and the server sends these files.
//! `packages/Common/Tests/Utils/HostCollector/HostCollectorDefaultConfig.test.ts` fails while
//! they differ (`UPDATE_HOST_COLLECTOR_DEFAULTS=true` rewrites them).
//!
//! On Linux the default reads only what the host has, as the installer found it: the journal
//! where journalctl is, systemd units where the system D-Bus is. A receiver that cannot start
//! stops the whole collector, so a default that asked for what a host lacks would send
//! nothing at all. Every default refers to the host's own URL and key through the
//! environment the installer gives the collector (`ONEUPTIME_URL`,
//! `ONEUPTIME_INGESTION_KEY`), so no config holds a key.

use super::HostCollectorOsType;

const LINUX: &str = include_str!("defaults/linux.yaml");
const LINUX_JOURNALD: &str = include_str!("defaults/linux-journald.yaml");
const LINUX_SYSTEMD: &str = include_str!("defaults/linux-systemd.yaml");
const LINUX_JOURNALD_SYSTEMD: &str = include_str!("defaults/linux-journald-systemd.yaml");
const WINDOWS: &str = include_str!("defaults/windows.yaml");
const MACOS: &str = include_str!("defaults/darwin.yaml");
const ANY: &str = include_str!("defaults/any.yaml");

/// What the installer found on a Linux host, which it reports with the supervisor's
/// description (`oneuptime.host.journald`, `oneuptime.host.systemd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostFeatures {
    /// journalctl and a journal: the journald receiver can read the logs.
    pub journald: bool,
    /// The system D-Bus: the systemd receiver can read the units.
    pub systemd: bool,
}

/// What a Linux host OneUptime knows nothing about gets: host metrics only.
pub const UNKNOWN_HOST_FEATURES: HostFeatures = HostFeatures {
    journald: false,
    systemd: false,
};

/// What the default for Linux reads on a host that has everything: what a new Collector
/// Config for Linux starts from.
pub const ALL_HOST_FEATURES: HostFeatures = HostFeatures {
    journald: true,
    systemd: true,
};

impl HostFeatures {
    /// The features a host reported, as the installer writes them (`"true"` or `"false"`),
    /// or `None` when it reported neither (`readHostCollectorHostFeatures`).
    pub fn read(journald: Option<&str>, systemd: Option<&str>) -> Option<Self> {
        if journald.is_none() && systemd.is_none() {
            return None;
        }
        Some(Self {
            journald: journald == Some("true"),
            systemd: systemd == Some("true"),
        })
    }

    /// As a host stores them: `"journald,systemd"`, `""` for none.
    pub fn to_text(self) -> String {
        let mut names = Vec::new();
        if self.journald {
            names.push("journald");
        }
        if self.systemd {
            names.push("systemd");
        }
        names.join(",")
    }

    /// Read back from [`HostFeatures::to_text`], or `None` when the host stored none.
    pub fn from_text(text: Option<&str>) -> Option<Self> {
        let text = text?;
        let names: Vec<&str> = text.split(',').map(str::trim).collect();
        Some(Self {
            journald: names.contains(&"journald"),
            systemd: names.contains(&"systemd"),
        })
    }
}

/// OneUptime's default config for hosts of this system (`getHostCollectorDefaultConfig`).
/// On Linux it reads what the host has; a host whose system is not known gets the config
/// every system can run.
pub fn default_host_collector_config(
    os_type: Option<HostCollectorOsType>,
    features: HostFeatures,
) -> &'static str {
    match os_type {
        Some(HostCollectorOsType::Linux) => match (features.journald, features.systemd) {
            (false, false) => LINUX,
            (true, false) => LINUX_JOURNALD,
            (false, true) => LINUX_SYSTEMD,
            (true, true) => LINUX_JOURNALD_SYSTEMD,
        },
        Some(HostCollectorOsType::Windows) => WINDOWS,
        Some(HostCollectorOsType::MacOS) => MACOS,
        Some(HostCollectorOsType::Any) | None => ANY,
    }
}

/// Every default, by the name of its file, for checks over all of them.
#[cfg(test)]
pub fn all_default_configs() -> [(&'static str, &'static str); 7] {
    [
        ("linux.yaml", LINUX),
        ("linux-journald.yaml", LINUX_JOURNALD),
        ("linux-systemd.yaml", LINUX_SYSTEMD),
        ("linux-journald-systemd.yaml", LINUX_JOURNALD_SYSTEMD),
        ("windows.yaml", WINDOWS),
        ("darwin.yaml", MACOS),
        ("any.yaml", ANY),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_sends_to_oneuptime_with_the_installers_environment() {
        for (name, text) in all_default_configs() {
            assert!(
                text.contains("endpoint: ${env:ONEUPTIME_URL}/otlp"),
                "{name} sends somewhere the installer does not set"
            );
            assert!(
                text.contains("x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}"),
                "{name}"
            );
            assert!(!text.contains("ONEUPTIME_OTLP_ENDPOINT"), "{name}");
        }
    }

    #[test]
    fn linux_reads_the_journal_and_units_only_where_the_host_has_them() {
        let none =
            default_host_collector_config(Some(HostCollectorOsType::Linux), UNKNOWN_HOST_FEATURES);
        assert!(!none.contains("journald:"));
        assert!(!none.contains("\n  systemd:"));
        let journal = default_host_collector_config(
            Some(HostCollectorOsType::Linux),
            HostFeatures {
                journald: true,
                systemd: false,
            },
        );
        assert!(journal.contains("journald:"));
        assert!(!journal.contains("\n  systemd:"));
        let all =
            default_host_collector_config(Some(HostCollectorOsType::Linux), ALL_HOST_FEATURES);
        assert!(all.contains("journald:"));
        assert!(all.contains("\n  systemd:"));
        // Other systems read the same whatever a host reports.
        assert_eq!(
            default_host_collector_config(
                Some(HostCollectorOsType::Windows),
                UNKNOWN_HOST_FEATURES
            ),
            default_host_collector_config(Some(HostCollectorOsType::Windows), ALL_HOST_FEATURES)
        );
        assert_eq!(
            default_host_collector_config(None, ALL_HOST_FEATURES),
            default_host_collector_config(Some(HostCollectorOsType::Any), UNKNOWN_HOST_FEATURES)
        );
    }

    #[test]
    fn features_are_stored_and_read_back_as_node_stores_them() {
        assert_eq!(HostFeatures::read(None, None), None);
        assert_eq!(
            HostFeatures::read(Some("true"), None),
            Some(HostFeatures {
                journald: true,
                systemd: false
            })
        );
        assert_eq!(ALL_HOST_FEATURES.to_text(), "journald,systemd");
        assert_eq!(UNKNOWN_HOST_FEATURES.to_text(), "");
        assert_eq!(HostFeatures::from_text(None), None);
        assert_eq!(
            HostFeatures::from_text(Some("")),
            Some(UNKNOWN_HOST_FEATURES)
        );
        assert_eq!(
            HostFeatures::from_text(Some(" systemd ,journald")),
            Some(ALL_HOST_FEATURES)
        );
    }
}
