//! Whether a store's content is scanned, and why not (Node's `DataStoreContentScanSchedule.ts`, at
//! `9d77202ce4e`): what Scan Now is refused with, in the words the store's page says it in.

use super::kinds::{kind_info, provider, TELEMETRY_KINDS, WORKER_CLAIMED_KINDS};
use uuid::Uuid;

/// The kinds a probe samples (`PROBE_SCANNABLE_DATA_STORE_KINDS`).
const PROBE_SCANNABLE_KINDS: [&str; 5] = [
    "PostgreSQL",
    "MySQL",
    "SQL Server",
    "Elasticsearch",
    "OpenSearch",
];
const STORE_SCAN_OFF: &str = "Content scanning is off for this store. Turn it on in its Settings.";
const ARCHIVED: &str =
    "A store that is no longer found is not scanned. It is scanned again once it is found.";
const PROJECT_SCAN_OFF: &str =
    "Content scanning is off for this project. Turn it on in Data Security's Settings.";
const PROJECT_TELEMETRY_SCAN_OFF: &str =
    "Telemetry scanning is off for this project. Turn it on in Data Security's Settings.";
const KIND_NOT_SCANNABLE: &str = "OneUptime cannot sample this kind of store's content yet.";
const KIND_NOT_SCANNABLE_BY_PROBE: &str = "A probe scans only stores you run: PostgreSQL, MySQL, SQL Server, Elasticsearch and OpenSearch. Scan this store from OneUptime's workers in its Settings.";
const NO_PROBE_VARIABLE: &str =
    "Name the probe's environment variable that holds the connection string, in its Settings.";
const PROBE_NOT_ALLOWED: &str =
    "Only a probe of this project's own scans a store. Pick one in its Settings.";
const TELEMETRY_IS_SCANNED_HOURLY: &str =
    "A service's telemetry is scanned every hour, with the project's telemetry scan.";

/// The probe a store is scanned from, as the project has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanProbe {
    /// Its name.
    pub name: String,
    /// Whether it is OneUptime's, for everyone.
    pub is_global: bool,
    /// Its project.
    pub project_id: Option<Uuid>,
    /// Whether it is known to be disconnected.
    pub is_disconnected: bool,
}

/// What decides whether a store's content is scanned (`DataStoreContentScanFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanFacts {
    /// The store's project.
    pub project_id: Uuid,
    /// Its kind.
    pub kind: String,
    /// Where it lives.
    pub provider: Option<String>,
    /// Its own Scan Content switch.
    pub is_content_scan_enabled: bool,
    /// Whether it is no longer found.
    pub is_archived: bool,
    /// The variable of its probe that holds its connection string.
    pub probe_connection_variable: Option<String>,
    /// Scanned from a probe: the probe, or none when the project has no such probe. None when
    /// OneUptime's workers scan it.
    pub scan_probe: Option<Option<ScanProbe>>,
    /// The project's switch for content.
    pub scans_content: bool,
    /// The project's switch for telemetry.
    pub scans_telemetry: bool,
}

/// Why Scan Now scans nothing, or none when it scans (`getDataStoreScanNowRefusalSentence`): it
/// scans only what a claim would hand out.
pub fn scan_now_refusal(facts: &ScanFacts) -> Option<String> {
    let said = |why: &str| Some(why.to_string());
    if TELEMETRY_KINDS.contains(&facts.kind.as_str()) {
        // Its own switch first, as for every store.
        return if !facts.is_content_scan_enabled {
            said(STORE_SCAN_OFF)
        } else if !facts.scans_telemetry {
            said(PROJECT_TELEMETRY_SCAN_OFF)
        } else {
            said(TELEMETRY_IS_SCANNED_HOURLY)
        };
    }
    if !facts.is_content_scan_enabled {
        return said(STORE_SCAN_OFF);
    }
    if facts.is_archived {
        return said(ARCHIVED);
    }
    let is_scannable = kind_info(&facts.kind).is_some_and(|info| info.is_content_scannable);
    let Some(probe) = &facts.scan_probe else {
        if !is_scannable || !WORKER_CLAIMED_KINDS.contains(&facts.kind.as_str()) {
            return said(KIND_NOT_SCANNABLE);
        }
        return (!facts.scans_content).then(|| PROJECT_SCAN_OFF.to_string());
    };
    if !is_scannable {
        return said(KIND_NOT_SCANNABLE);
    }
    if facts.provider.as_deref() != Some(provider::SELF_MANAGED)
        || !PROBE_SCANNABLE_KINDS.contains(&facts.kind.as_str())
    {
        return said(KIND_NOT_SCANNABLE_BY_PROBE);
    }
    if facts
        .probe_connection_variable
        .as_deref()
        .unwrap_or_default()
        .is_empty()
    {
        return said(NO_PROBE_VARIABLE);
    }
    if !facts.scans_content {
        return said(PROJECT_SCAN_OFF);
    }
    match probe {
        // Never a global probe, even an instance's own: it never reads a store.
        Some(probe)
            if !probe.is_global
                && probe
                    .project_id
                    .is_none_or(|project| project == facts.project_id) =>
        {
            probe.is_disconnected.then(|| {
                let name = Some(probe.name.as_str()).filter(|name| !name.is_empty());
                format!(
                    "Nothing scans this store while {} is disconnected.",
                    name.unwrap_or("its probe")
                )
            })
        }
        _ => said(PROBE_NOT_ALLOWED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_workers() -> ScanFacts {
        ScanFacts {
            project_id: Uuid::nil(),
            kind: "PostgreSQL".to_string(),
            provider: Some(provider::SELF_MANAGED.to_string()),
            is_content_scan_enabled: true,
            is_archived: false,
            probe_connection_variable: None,
            scan_probe: None,
            scans_content: true,
            scans_telemetry: true,
        }
    }

    fn by_probe() -> ScanFacts {
        ScanFacts {
            probe_connection_variable: Some("ORDERS_DB".to_string()),
            scan_probe: Some(Some(ScanProbe {
                name: "Office".to_string(),
                is_global: false,
                project_id: Some(Uuid::nil()),
                is_disconnected: false,
            })),
            ..by_workers()
        }
    }

    #[test]
    fn a_store_is_scanned_now_only_when_a_claim_would_hand_it_out() {
        assert_eq!(scan_now_refusal(&by_workers()), None);
        assert_eq!(scan_now_refusal(&by_probe()), None);
        let of_probe = |change: fn(&mut ScanProbe)| {
            let mut facts = by_probe();
            if let Some(Some(probe)) = &mut facts.scan_probe {
                change(probe);
            }
            facts
        };
        for (facts, why) in [
            (
                ScanFacts {
                    is_content_scan_enabled: false,
                    ..by_workers()
                },
                STORE_SCAN_OFF,
            ),
            (
                ScanFacts {
                    is_archived: true,
                    ..by_workers()
                },
                ARCHIVED,
            ),
            (
                ScanFacts {
                    scans_content: false,
                    ..by_workers()
                },
                PROJECT_SCAN_OFF,
            ),
            (
                ScanFacts {
                    kind: "Snowflake".to_string(),
                    ..by_workers()
                },
                KIND_NOT_SCANNABLE,
            ),
            (
                ScanFacts {
                    kind: "Logs".to_string(),
                    ..by_workers()
                },
                TELEMETRY_IS_SCANNED_HOURLY,
            ),
            (
                ScanFacts {
                    kind: "Logs".to_string(),
                    scans_telemetry: false,
                    ..by_workers()
                },
                PROJECT_TELEMETRY_SCAN_OFF,
            ),
            (
                ScanFacts {
                    probe_connection_variable: None,
                    ..by_probe()
                },
                NO_PROBE_VARIABLE,
            ),
            (
                ScanFacts {
                    kind: "AWS S3 Bucket".to_string(),
                    provider: Some("aws".to_string()),
                    ..by_probe()
                },
                KIND_NOT_SCANNABLE_BY_PROBE,
            ),
            (
                ScanFacts {
                    scan_probe: Some(None),
                    ..by_probe()
                },
                PROBE_NOT_ALLOWED,
            ),
            (of_probe(|probe| probe.is_global = true), PROBE_NOT_ALLOWED),
            (
                of_probe(|probe| probe.project_id = Some(Uuid::from_u128(1))),
                PROBE_NOT_ALLOWED,
            ),
            (
                of_probe(|probe| probe.is_disconnected = true),
                "Nothing scans this store while Office is disconnected.",
            ),
        ] {
            assert_eq!(scan_now_refusal(&facts).as_deref(), Some(why), "{facts:?}");
        }
    }
}
