//! The App replicas that refuse the probes their work (#14998, Node's
//! `ProbeWorkRefusals`, issues #11322 and #11323).
//!
//! Each App replica that serves probes counts, lane by lane, the requests it
//! gave a slot and the ones it answered busy, and keeps its episode of
//! refusing most of them (`ou_monitor::probe_refusal_alarm`). The view each
//! replica writes into the `probe-scheduling-metrics` hash every ten seconds
//! carries those episodes (`refusalEpisodes`), and the views written in the
//! last 30 seconds are read here, as `/metrics/probe-scheduling` reads them
//! ([`crate::probe_scheduling`]): each replica's first episode of a lane that
//! hands out probe work - the work, monitor-list and network-devices lanes -
//! read strictly (`ProbeSchedulingFleetMetrics.getWorkRefusal`).
//!
//! OneUptime Health says, as something to fix, when a replica still answers
//! most probe requests busy (`probeWorkFindings`), and the Outage
//! Notifications tell master admins (`ServerAlertSubject.ProbeWorkRefused`).

use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use serde_json::Value;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::probe_scheduling::read_views;
use crate::status_health::InstallationHealthLevel;

/// The finding (`InstallationHealthFindingId.ProbeWorkRefused`).
pub const PROBE_WORK_REFUSED: &str = "probe-work-refused";

/// The lanes that hand out probe work: a refusal of the monitor tests' lane
/// delays a test, not a monitor's checks.
const WORK_LANES: [&str; 3] = ["work", "monitor-list", "network-devices"];

/// One App replica's episode of refusing the probes their work (`ProbeWorkRefusal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeWorkRefusal {
    /// The replica: its host name and process (on Kubernetes, the pod's name).
    pub replica: String,
    /// The first request the episode refused.
    pub since: DateTime<Utc>,
    /// The end of its latest refusing minute.
    pub last_refusing_at: DateTime<Utc>,
    /// Whether it still answers most probe requests busy.
    pub is_refusing_now: bool,
    /// The requests of the episode's refusing runs, and how many it refused.
    pub asked: u64,
    pub refused: u64,
    /// How many probes it refused work, each once.
    pub probes: u64,
}

/// Every App replica's, as one reader read them (`ProbeWorkRefusals`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeWorkRefusals {
    /// The replicas in an episode, the earliest first. Empty: none is.
    pub replicas: Vec<ProbeWorkRefusal>,
    /// The App replicas whose view was read.
    pub replicas_reporting: usize,
}

impl ProbeWorkRefusals {
    /// Whether any replica is in an episode of refusing the probes their work (`isRefusing`).
    pub fn is_refusing(&self) -> bool {
        !self.replicas.is_empty()
    }

    /// The replicas that still answer most probe requests busy (`getRefusingNow`).
    pub fn refusing_now(&self) -> Vec<&ProbeWorkRefusal> {
        self.replicas
            .iter()
            .filter(|replica| replica.is_refusing_now)
            .collect()
    }

    /// Whether any replica still answers most probe requests busy (`isRefusingNow`).
    pub fn is_refusing_now(&self) -> bool {
        self.replicas.iter().any(|replica| replica.is_refusing_now)
    }
}

/// When the earliest of `replicas` began refusing (`getSince`).
pub fn refusing_since(replicas: &[&ProbeWorkRefusal]) -> Option<DateTime<Utc>> {
    replicas.iter().map(|replica| replica.since).min()
}

/// The most probes any of `replicas` refused (`getProbeCount`).
pub fn refused_probe_count(replicas: &[&ProbeWorkRefusal]) -> u64 {
    replicas
        .iter()
        .map(|replica| replica.probes)
        .max()
        .unwrap_or(0)
}

/// A count as a view writes it: a whole, finite number from 0 (`isCount`).
fn count(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .map(|number| number as u64)
    })
}

/// A time in ms since the epoch, as a view writes it.
fn time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let ms = count(value)?;
    DateTime::from_timestamp_millis(i64::try_from(ms).ok()?)
}

/// The first episode of a lane that hands out probe work in a replica's view,
/// read strictly (`getWorkRefusal`): anything else is none.
pub fn work_refusal(view: &Value) -> Option<ProbeWorkRefusal> {
    let replica = view.get("replica").and_then(Value::as_str)?;
    view.get("refusalEpisodes")
        .and_then(Value::as_array)?
        .iter()
        .find_map(|episode| {
            let lane = episode.get("lane").and_then(Value::as_str)?;
            if !WORK_LANES.contains(&lane) {
                return None;
            }
            Some(ProbeWorkRefusal {
                replica: replica.to_string(),
                since: time(episode.get("since"))?,
                last_refusing_at: time(episode.get("lastRefusingAt"))?,
                is_refusing_now: episode.get("isRefusingNow") == Some(&Value::Bool(true)),
                asked: count(episode.get("asked"))?,
                refused: count(episode.get("refused"))?,
                probes: count(episode.get("probes"))?,
            })
        })
}

/// Every replica's from their views, the earliest first (`getWorkRefusals`).
pub fn work_refusals(views: &[Value]) -> ProbeWorkRefusals {
    let mut replicas: Vec<ProbeWorkRefusal> = views.iter().filter_map(work_refusal).collect();
    replicas.sort_by_key(|replica| replica.since);
    ProbeWorkRefusals {
        replicas,
        replicas_reporting: views.len(),
    }
}

/// Every replica's, read from the hash at `key` (`readWorkRefusals`): none
/// when the hash cannot be read, so nothing is known.
pub async fn read_work_refusals(
    cache: &dyn CacheBackend,
    key: &str,
    now: DateTime<Utc>,
) -> Option<ProbeWorkRefusals> {
    read_views(cache, key, now.timestamp_millis())
        .await
        .map(|views| work_refusals(&views))
}

/// What the refusals say is wrong (`probeWorkFindings`): while a replica
/// still answers most probe requests busy, something to fix, naming each
/// such replica, since when the earliest began, and how many probes the one
/// that refused most refused.
pub fn probe_work_findings(
    refusals: Option<&ProbeWorkRefusals>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let Some(refusals) = refusals else {
        return Vec::new();
    };
    let refusing = refusals.refusing_now();
    if refusing.is_empty() {
        return Vec::new();
    }
    let catalogue = catalogue();
    let names = refusing
        .iter()
        .map(|replica| replica.replica.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut built = finding(
        PROBE_WORK_REFUSED,
        InstallationHealthLevel::Fix,
        install_kind,
    )
    .value("replicas", names)
    .plural(
        "probes",
        catalogue.plural("probes", refused_probe_count(&refusing)),
    )
    .guide_path(catalogue.guide("probeBehind"));
    if let Some(since) = refusing_since(&refusing) {
        built = built.time("time", since);
    }
    vec![built.build()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const START: i64 = 1_765_000_000_000;

    fn view(replica: &str, episodes: Value) -> Value {
        json!({ "replica": replica, "at": START, "refusalEpisodes": episodes })
    }

    fn episode(lane: &str, since: i64, is_refusing_now: bool, probes: u64) -> Value {
        json!({
            "lane": lane,
            "since": since,
            "lastRefusingAt": since + 300_000,
            "isRefusingNow": is_refusing_now,
            "asked": 40,
            "refused": 36,
            "probes": probes,
        })
    }

    #[test]
    fn a_replicas_first_work_episode_is_read_strictly() -> Result<(), &'static str> {
        // The monitor tests' lane hands out no monitor checks: passed over.
        let refusal = work_refusal(&view(
            "app-1",
            json!([
                episode("monitor-tests", START, true, 9),
                episode("monitor-list", START + 1, true, 4)
            ]),
        ))
        .ok_or("read")?;
        assert_eq!(refusal.replica, "app-1");
        assert_eq!(refusal.probes, 4);
        assert_eq!(refusal.since.timestamp_millis(), START + 1);
        assert!(refusal.is_refusing_now);
        // A count that is not one, or no episodes: none.
        let mut broken = episode("work", START, true, 4);
        broken["asked"] = json!(-1);
        assert_eq!(work_refusal(&view("app-1", json!([broken]))), None);
        assert_eq!(work_refusal(&view("app-1", json!("nope"))), None);
        assert_eq!(work_refusal(&json!({ "refusalEpisodes": [] })), None);
        Ok(())
    }

    #[test]
    fn every_replicas_refusals_are_the_earliest_first_and_those_refusing_now_count() {
        let refusals = work_refusals(&[
            view("app-2", json!([episode("work", START + 60_000, true, 7)])),
            view("app-1", json!([episode("work", START, false, 12)])),
            view("app-3", json!([])),
        ]);
        assert_eq!(refusals.replicas_reporting, 3);
        assert_eq!(
            refusals
                .replicas
                .iter()
                .map(|replica| replica.replica.as_str())
                .collect::<Vec<_>>(),
            vec!["app-1", "app-2"]
        );
        assert!(refusals.is_refusing());
        assert!(refusals.is_refusing_now());
        let now = refusals.refusing_now();
        assert_eq!(now.len(), 1);
        assert_eq!(refused_probe_count(&now), 7);
        assert_eq!(
            refusing_since(&now).map(|since| since.timestamp_millis()),
            Some(START + 60_000)
        );
        assert!(!work_refusals(&[view("app-1", json!([]))]).is_refusing());
    }

    #[test]
    fn a_replica_refusing_now_is_something_to_fix_naming_it() {
        let refusals = work_refusals(&[
            view("app-1", json!([episode("work", START, true, 1)])),
            view("app-2", json!([episode("work", START + 60_000, true, 30)])),
            view("app-3", json!([episode("work", START - 60_000, false, 99)])),
        ]);
        let found = probe_work_findings(Some(&refusals), InstallKind::Kubernetes);
        assert_eq!(found.len(), 1);
        let finding = &found[0];
        assert_eq!(finding.id, PROBE_WORK_REFUSED);
        assert_eq!(finding.level, InstallationHealthLevel::Fix);
        assert_eq!(
            finding.values.get("replicas").map(String::as_str),
            Some("app-1, app-2")
        );
        assert!(
            finding.sentence.contains("refused 30 probes their work"),
            "{}",
            finding.sentence
        );
        assert_eq!(
            finding.guide_path.as_deref(),
            Some("/docs/probe/custom-probe#a-probe-is-behind")
        );
        assert!(finding
            .times
            .as_ref()
            .is_some_and(|times| times.contains_key("time")));
        // None refusing now, or nothing read: nothing to say.
        let over = work_refusals(&[view("app-3", json!([episode("work", START, false, 99)]))]);
        assert!(probe_work_findings(Some(&over), InstallKind::Kubernetes).is_empty());
        assert!(probe_work_findings(None, InstallKind::Kubernetes).is_empty());
    }
}
