//! The global probes' releases, as OneUptime Health says them (#14998, the
//! `global-probes` row of table 2; the Node release's
//! `globalProbeReleaseFindings` and
//! `ComponentVersionsUtil.getGlobalProbeReleaseSpecs`, #12772).
//!
//! A global probe is no longer assumed to run the server's release:
//! OneUptime updates the probes it runs only when their rollout succeeds,
//! and never one started by hand. Worth a look, `global-probe-release-<id>`:
//!
//! - a connected global probe a minor release or more from the server's,
//!   once the server's release has run here for
//!   [`GLOBAL_PROBE_RELEASE_GRACE_MS`], when when it started is known;
//! - one whose replicas have run different releases side by side for
//!   [`GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS`], naming each replica.
//!
//! A release is compared by its numbers alone: nothing is said while the
//! server runs a test or pre-release build, or knows no release of its own,
//! nor of a probe that says none.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use sqlx::PgPool;
use uuid::Uuid;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::probe_fleet::ReplicaDiagnostics;
use crate::process_health::ProcessRunning;
use crate::status_health::InstallationHealthLevel;
use crate::version_util;

/// The finding's `InstallationHealthFindingId`.
pub const GLOBAL_PROBE_RELEASE: &str = "global-probe-release";

/// How long a server release runs before a global probe still on another
/// one is a finding: the probes follow an upgrade, and a rollout takes
/// minutes (`GLOBAL_PROBE_RELEASE_GRACE_MS`).
pub const GLOBAL_PROBE_RELEASE_GRACE_MS: i64 = 10 * 60 * 1000;
/// How long two releases among one probe's replicas run side by side before
/// that is a finding (`GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS`).
pub const GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS: i64 = 10 * 60 * 1000;
/// A probe replica that has not reported for this long is gone
/// (`GLOBAL_PROBE_REPLICA_FRESH_FOR_MS`).
pub const GLOBAL_PROBE_REPLICA_FRESH_FOR_MS: i64 = 3 * 60 * 1000;
/// The most replicas a finding names (`REPLICAS_NAMED_AT_MOST`).
const REPLICAS_NAMED_AT_MOST: usize = 10;
/// The most connected global probes read (`MAX_FLEET_PROBES_FOR_DIAGNOSTICS`).
const MAX_PROBES: i64 = 200;

/// A connected global probe, and the release it last reported
/// (`GlobalProbeReleaseRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalProbeRelease {
    /// Its id.
    pub probe_id: String,
    /// Its name, or its id when it has none.
    pub name: String,
    /// What its replicas last said, or the label it was made with; `None`
    /// when neither says anything.
    pub version: Option<String>,
}

/// One of a probe's replicas, as it last reported (`GlobalProbeReplicaRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaRelease {
    /// Its pod's or container's name.
    pub hostname: String,
    /// The release it said it runs.
    pub reported_version: Option<String>,
    /// When it last reported, on its own clock.
    pub reported_at: DateTime<Utc>,
    /// How long it had run then.
    pub uptime_seconds: u64,
}

impl ReplicaRelease {
    /// A replica's release, as its report says it.
    pub fn of(replica: &ReplicaDiagnostics) -> Self {
        Self {
            hostname: replica.hostname.clone(),
            reported_version: replica.reported_version.clone(),
            reported_at: replica.reported_at,
            uptime_seconds: replica.uptime_seconds,
        }
    }
}

/// The release a global probe last reported, written canonically, else as
/// it said it; else the label it was made with, for a probe from before
/// 17.1.0 (`getProbeRelease`, `getReportedProbeRelease`).
fn probe_release(reported: Option<&str>, label: Option<&str>) -> Option<String> {
    let reported = reported
        .map(str::trim)
        .filter(|reported| !reported.is_empty());
    if let Some(reported) = reported {
        return Some(version_util::canonicalize(reported).unwrap_or_else(|| reported.to_string()));
    }
    label
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(str::to_string)
}

/// A connected global probe's row: its id, name, reported release and label.
type ProbeReleaseRow = (Uuid, Option<String>, Option<String>, Option<String>);

/// The connected global probes and the release each last reported, at most
/// [`MAX_PROBES`] (`readGlobalProbeReleases`).
pub async fn read_global_probe_releases(
    pool: &PgPool,
) -> Result<Vec<GlobalProbeRelease>, sqlx::Error> {
    let rows: Vec<ProbeReleaseRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "reportedVersion", "probeVersion"::text
           FROM "Probe"
           WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE
             AND LOWER(COALESCE("connectionStatus", '')) = 'connected'
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1"#,
    )
    .bind(MAX_PROBES)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, reported, label)| {
            let probe_id = id.to_string();
            GlobalProbeRelease {
                name: name
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| probe_id.clone()),
                version: probe_release(reported.as_deref(), label.as_deref()),
                probe_id,
            }
        })
        .collect())
}

/// Since when the server's release `version` runs here: the start of its
/// earliest process on it, when the processes were read.
pub fn release_since(running: &[ProcessRunning], version: &str) -> Option<DateTime<Utc>> {
    running
        .iter()
        .filter(|process| process.view.version == version)
        .filter_map(|process| DateTime::parse_from_rfc3339(&process.view.started_at).ok())
        .map(|at| at.with_timezone(&Utc))
        .min()
}

/// The server's release, written canonically, or `None` when nothing is
/// compared against it: no release, or a test or pre-release build
/// (`getServerRelease`).
fn server_release(version: &str) -> Option<String> {
    let parsed = version_util::parse(version)?;
    if parsed.prerelease.is_some() {
        return None;
    }
    Some(format!(
        "{}.{}.{}",
        parsed.major, parsed.minor, parsed.patch
    ))
}

/// Whether two releases are a minor release or more apart; false when either
/// says none (`isMinorReleaseApart`).
fn is_minor_release_apart(a: &str, b: &str) -> bool {
    match (version_util::parse(a), version_util::parse(b)) {
        (Some(left), Some(right)) => left.major != right.major || left.minor != right.minor,
        _ => false,
    }
}

/// Two releases by their numbers alone (`compareReleases`).
fn compare_releases(a: &str, b: &str) -> Ordering {
    match (version_util::parse(a), version_util::parse(b)) {
        (Some(a), Some(b)) => (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch)),
        _ => Ordering::Equal,
    }
}

/// A probe's replicas that still report, when they run more than one
/// release and have for [`GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS`]: each
/// release has had a replica up that long. Empty otherwise, as during a
/// rollout (`getMixedReplicas`).
fn mixed_replicas(replicas: &[ReplicaRelease], now: DateTime<Utc>) -> Vec<(String, String)> {
    let now_ms = now.timestamp_millis();
    let fresh: Vec<(String, String, i64)> = replicas
        .iter()
        .filter_map(|replica| {
            let release = version_util::canonicalize(replica.reported_version.as_deref()?)?;
            let reported_at_ms = replica.reported_at.timestamp_millis();
            if reported_at_ms <= 0 || reported_at_ms < now_ms - GLOBAL_PROBE_REPLICA_FRESH_FOR_MS {
                return None;
            }
            // Up since it started, to now.
            let up_ms = now_ms - reported_at_ms
                + i64::try_from(replica.uptime_seconds)
                    .unwrap_or(i64::MAX / 1000)
                    .saturating_mul(1000);
            Some((replica.hostname.clone(), release, up_ms))
        })
        .collect();
    // The longest any replica of each release has been up.
    let mut longest_up: BTreeMap<&str, i64> = BTreeMap::new();
    for (_, release, up_ms) in &fresh {
        let longest = longest_up.entry(release.as_str()).or_insert(0);
        *longest = (*longest).max(*up_ms);
    }
    if longest_up.len() < 2 {
        return Vec::new();
    }
    let side_by_side_ms = longest_up.values().copied().min().unwrap_or(0);
    if side_by_side_ms < GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS {
        return Vec::new();
    }
    let mut mixed: Vec<(String, String)> = fresh
        .into_iter()
        .map(|(hostname, release, _)| (hostname, release))
        .collect();
    mixed.sort_by(|a, b| compare_releases(&a.1, &b.1).then_with(|| a.0.cmp(&b.0)));
    mixed
}

/// Replicas as a finding names them: `"probe-7d9f-abc 18.3.0, probe-7d9f-def
/// 18.4.0"`, ten at most and how many more (`describeReplicas`).
fn describe_replicas(replicas: &[(String, String)]) -> String {
    let mut named: Vec<String> = replicas
        .iter()
        .take(REPLICAS_NAMED_AT_MOST)
        .map(|(hostname, release)| format!("{hostname} {release}"))
        .collect();
    if replicas.len() > REPLICAS_NAMED_AT_MOST {
        named.push(format!("+{}", replicas.len() - REPLICAS_NAMED_AT_MOST));
    }
    named.join(", ")
}

/// The fix for a global probe on another release, for the install
/// (`getGlobalProbeReleaseFix`).
fn release_fix(install_kind: InstallKind) -> &'static str {
    let key = match install_kind {
        InstallKind::DockerCompose => "globalProbeReleaseFix.dockerCompose",
        InstallKind::DockerComposeQuickstart => "globalProbeReleaseFix.quickstart",
        InstallKind::Kubernetes => "globalProbeReleaseFix.kubernetes",
        InstallKind::Unknown => "globalProbeReleaseFix.unknown",
    };
    catalogue().word(key)
}

/// The global probes to say something of (`globalProbeReleaseFindings`): a
/// connected one a minor release or more from the server's `server_version`,
/// once that release has run here for [`GLOBAL_PROBE_RELEASE_GRACE_MS`]
/// since `since` when that is known; and one whose replicas (`replicas_of`)
/// have run different releases side by side for
/// [`GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS`].
pub fn global_probe_release_findings(
    server_version: &str,
    since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    probes: &[GlobalProbeRelease],
    replicas_of: impl Fn(&str) -> Vec<ReplicaRelease>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let Some(server) = server_release(server_version) else {
        return Vec::new();
    };
    let is_past_grace = since.is_none_or(|since| {
        since.timestamp_millis() <= now.timestamp_millis() - GLOBAL_PROBE_RELEASE_GRACE_MS
    });
    let catalogue = catalogue();
    let fix = release_fix(install_kind);
    let mut findings = Vec::new();
    for probe in probes {
        let release = probe
            .version
            .as_deref()
            .and_then(version_util::canonicalize);
        let is_apart = is_past_grace
            && release
                .as_deref()
                .is_some_and(|release| is_minor_release_apart(release, &server));
        let replicas = mixed_replicas(&replicas_of(&probe.probe_id), now);
        if !is_apart && replicas.is_empty() {
            continue;
        }
        let words = match (is_apart, replicas.is_empty()) {
            (true, false) => "globalProbeRelease.both",
            (false, false) => "globalProbeRelease.replicasDiffer",
            _ => "globalProbeRelease.differs",
        };
        let mut found = finding(
            GLOBAL_PROBE_RELEASE,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .words(catalogue.word(words))
        .fix(fix)
        .value(
            "probe",
            if probe.name.is_empty() {
                probe.probe_id.clone()
            } else {
                probe.name.clone()
            },
        )
        .value("probeRelease", release.clone().unwrap_or_default())
        .value("serverRelease", server.clone())
        .value("replicas", describe_replicas(&replicas))
        .admin_path(catalogue.admin_path("versions"))
        .guide_path(catalogue.guide("versions"))
        .build();
        found.id = format!("{GLOBAL_PROBE_RELEASE}-{}", probe.probe_id);
        findings.push(found);
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn probe(id: &str, version: Option<&str>) -> GlobalProbeRelease {
        GlobalProbeRelease {
            probe_id: id.to_string(),
            name: format!("{id}-name"),
            version: version.map(str::to_string),
        }
    }

    fn replica(
        hostname: &str,
        version: &str,
        ago_secs: i64,
        uptime_seconds: u64,
    ) -> ReplicaRelease {
        ReplicaRelease {
            hostname: hostname.to_string(),
            reported_version: Some(version.to_string()),
            reported_at: Utc::now() - Duration::seconds(ago_secs),
            uptime_seconds,
        }
    }

    #[test]
    fn a_probes_release_is_what_it_reported_else_its_label() {
        assert_eq!(
            probe_release(Some(" v18.4.0 "), Some("1.0.0")),
            Some("18.4.0".to_string())
        );
        assert_eq!(
            probe_release(Some("unknown"), None),
            Some("unknown".to_string())
        );
        assert_eq!(
            probe_release(Some("  "), Some(" 1.0.0 ")),
            Some("1.0.0".to_string())
        );
        assert_eq!(probe_release(None, None), None);
    }

    #[test]
    fn a_probe_a_minor_release_from_the_servers_is_worth_a_look_after_the_grace() {
        let now = Utc::now();
        let probes = [
            probe("a", Some("18.3.9")),
            probe("b", Some("18.4.7")),
            probe("c", Some("unknown")),
            probe("d", None),
        ];
        let found = global_probe_release_findings(
            "18.4.0",
            Some(now - Duration::hours(1)),
            now,
            &probes,
            |_| Vec::new(),
            InstallKind::DockerCompose,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        let said = &found[0];
        assert_eq!(said.id, "global-probe-release-a");
        assert_eq!(said.level, InstallationHealthLevel::Warn);
        assert_eq!(
            said.sentence,
            "Global probe a-name runs 18.3.9; this OneUptime runs 18.4.0."
        );
        assert_eq!(
            said.fix_sentence.as_deref(),
            Some("Run npm run update to update the probes Docker Compose runs. A probe you started yourself: pull oneuptime/probe:18.4.0 and start it again.")
        );
        assert_eq!(said.admin_path.as_deref(), Some("/admin/health/versions"));
        assert_eq!(
            said.guide_path.as_deref(),
            Some("/docs/self-hosted/architecture#when-parts-of-oneuptime-run-different-releases-or-settings")
        );
        // Within the grace from the server's own start on its release: nothing.
        assert!(global_probe_release_findings(
            "18.4.0",
            Some(now - Duration::minutes(5)),
            now,
            &probes,
            |_| Vec::new(),
            InstallKind::DockerCompose,
        )
        .is_empty());
        // A test or pre-release build of the server: nothing is compared.
        assert!(global_probe_release_findings(
            "18.4.0-test",
            None,
            now,
            &probes,
            |_| Vec::new(),
            InstallKind::DockerCompose,
        )
        .is_empty());
    }

    #[test]
    fn replicas_on_different_releases_side_by_side_are_named() {
        let now = Utc::now();
        let probes = [probe("a", Some("18.4.0"))];
        let replicas = |_: &str| {
            vec![
                replica("probe-def", "18.4.0", 30, 3600),
                replica("probe-abc", "18.3.0", 20, 7200),
                // Gone: not reported for more than three minutes.
                replica("probe-old", "18.2.0", 600, 99_999),
            ]
        };
        let found = global_probe_release_findings(
            "18.4.0",
            None,
            now,
            &probes,
            replicas,
            InstallKind::Kubernetes,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].sentence,
            "The replicas of global probe a-name run different releases: probe-abc 18.3.0, probe-def 18.4.0. This OneUptime runs 18.4.0."
        );
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix
                .starts_with("Run helm upgrade, and check that the probe's new pods start")));
        // A rollout under way: the new release has not been up ten minutes.
        let rolling = |_: &str| {
            vec![
                replica("probe-def", "18.4.0", 30, 60),
                replica("probe-abc", "18.3.0", 20, 7200),
            ]
        };
        assert!(global_probe_release_findings(
            "18.4.0",
            None,
            now,
            &probes,
            rolling,
            InstallKind::Kubernetes
        )
        .is_empty());
        // Both: the probe is apart, and its replicas differ.
        let apart = [probe("a", Some("18.2.0"))];
        let both = global_probe_release_findings(
            "18.4.0",
            None,
            now,
            &apart,
            replicas,
            InstallKind::DockerComposeQuickstart,
        );
        assert_eq!(
            both[0].sentence,
            "Global probe a-name runs 18.2.0; this OneUptime runs 18.4.0. Its replicas run different releases: probe-abc 18.3.0, probe-def 18.4.0."
        );
        assert!(both[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.starts_with("Download compose.quickstart.yml")));
    }

    #[test]
    fn ten_replicas_are_named_at_most() {
        let replicas: Vec<(String, String)> = (0..12)
            .map(|index| (format!("probe-{index:02}"), "18.4.0".to_string()))
            .collect();
        let described = describe_replicas(&replicas);
        assert!(described.ends_with("probe-09 18.4.0, +2"), "{described}");
    }
}
