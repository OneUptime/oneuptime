//! The types that Prometheus gives its metrics in remote write 1.0. It sends them about once a
//! minute in requests of their own, and the series in between have only their names, which do not
//! say that `ifHCInOctets` is a counter. What a name does not say is kept here for each project,
//! in the server's cache, so that every server that takes the project's series knows it.

use super::{of_family, PromMetadata, PromMetricKind, FAMILY_SUFFIXES};
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_telemetry::ttl_cache::TtlCache;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The namespace of the keys, one for each project.
const NAMESPACE: &str = "prometheus-metric-types";
/// How long a type is kept that nobody sends any more.
const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// Where programs give one name different types, how many seconds after the kept one was last sent
/// another may take its place: until then it stays, so a metric does not change with each request.
const HOLDS_SECONDS: i64 = 10 * 60;
/// How long a server goes by the types it read.
const READ_AGAIN_AFTER: Duration = Duration::from_secs(60);
/// The most that is kept of a project, in bytes: the types of some 10,000 metrics.
const MAX_BYTES: usize = 1024 * 1024;
/// What an entry takes beside its name.
const ENTRY_BYTES: usize = 64;
/// How many projects' types a server has at hand.
const PROJECTS_AT_HAND: usize = 200;

/// A type, and when it was last sent, in Unix seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Sent {
    kind: PromMetricKind,
    at: i64,
}

/// The types of a project's metrics that their names do not say, by the metric's family.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct KnownTypes(HashMap<String, Sent>);

impl KnownTypes {
    /// The type of the metric `name`.
    pub(super) fn kind_of(&self, name: &str) -> Option<PromMetricKind> {
        of_family(name, &self.0).map(|sent| sent.kind)
    }

    /// Takes in the types that were `sent` at `now`: whether what is kept is another now.
    fn take_in(&mut self, sent: &[(String, PromMetadata)], now: i64) -> bool {
        let kept = self.0.len();
        self.0
            .retain(|_, sent| now - sent.at < KEPT_FOR.as_secs() as i64);
        let mut is_changed = self.0.len() < kept;
        let mut bytes: usize = self.0.keys().map(|family| bytes_of(family)).sum();
        for (family, metadata) in sent {
            let Some(kind) = metadata.kind else {
                continue;
            };
            let before = self.0.get(family).copied();
            let is_due = match before {
                // Its time is not written anew each minute.
                Some(before) if before.kind == kind => now - before.at >= HOLDS_SECONDS / 2,
                Some(before) => now - before.at >= HOLDS_SECONDS,
                None => !is_said_by_name(family, kind) && bytes + bytes_of(family) <= MAX_BYTES,
            };
            if !is_due {
                continue;
            }
            is_changed = true;
            if is_said_by_name(family, kind) {
                self.0.remove(family);
                bytes -= bytes_of(family);
                continue;
            }
            if before.is_none() {
                bytes += bytes_of(family);
            }
            self.0.insert(family.clone(), Sent { kind, at: now });
        }
        is_changed
    }
}

fn bytes_of(family: &str) -> usize {
    family.len() + ENTRY_BYTES
}

/// Whether the metrics of a family are taken for what they are by their names alone, as
/// `prom_shape` does it: `_total` is a counter, and what has no ending of a family is a gauge.
fn is_said_by_name(family: &str, kind: PromMetricKind) -> bool {
    match kind {
        PromMetricKind::Counter => family.ends_with("_total"),
        PromMetricKind::Gauge => !FAMILY_SUFFIXES
            .iter()
            .any(|suffix| family.ends_with(suffix)),
        PromMetricKind::GaugeHistogram | PromMetricKind::Histogram | PromMetricKind::Summary => {
            false
        }
    }
}

/// A project's types as this server last read them.
#[derive(Debug, Clone)]
struct AtHand {
    types: Arc<KnownTypes>,
    read_at: Instant,
}

/// The types that each project's Prometheus servers gave its metrics.
pub struct PrometheusTypes {
    cache: Arc<dyn CacheBackend>,
    at_hand: Mutex<TtlCache<AtHand>>,
}

impl fmt::Debug for PrometheusTypes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrometheusTypes").finish_non_exhaustive()
    }
}

impl PrometheusTypes {
    /// The types that are kept in `cache`, the server's.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            cache,
            at_hand: Mutex::new(TtlCache::new(PROJECTS_AT_HAND)),
        }
    }

    /// What is known of the project's metrics once a request has come in which these types were
    /// `sent`. They are kept for the requests after it. Where two servers do so at one moment, the
    /// types that the first of them wrote are lost until they are sent again, a minute later.
    pub(super) async fn known_with(
        &self,
        project_id: &str,
        sent: &[(String, PromMetadata)],
    ) -> Arc<KnownTypes> {
        let now = Instant::now();
        let unix_seconds = Utc::now().timestamp();
        let at_hand = self.at_hand.lock().get(project_id, now);
        if let Some(AtHand { types, read_at }) = &at_hand {
            let says_nothing_new =
                || sent.is_empty() || !KnownTypes::clone(types).take_in(sent, unix_seconds);
            if now.duration_since(*read_at) < READ_AGAIN_AFTER && says_nothing_new() {
                return Arc::clone(types);
            }
        }
        let key = format!("{NAMESPACE}-{project_id}");
        let mut types = self.read(&key).await.unwrap_or_else(|err| {
            tracing::warn!(
                project_id,
                "The types of the project's Prometheus metrics could not be read: {err}"
            );
            at_hand.map_or_else(KnownTypes::default, |at_hand| (*at_hand.types).clone())
        });
        if types.take_in(sent, unix_seconds) {
            if let Err(err) = self.write(&key, &types).await {
                tracing::warn!(
                    project_id,
                    "The types of the project's Prometheus metrics could not be kept: {err}"
                );
            }
        }
        let types = Arc::new(types);
        let at_hand = AtHand {
            types: Arc::clone(&types),
            read_at: now,
        };
        self.at_hand.lock().set(project_id, at_hand, KEPT_FOR, now);
        types
    }

    async fn read(&self, key: &str) -> Result<KnownTypes, String> {
        let kept = self.cache.get(key).await.map_err(|err| err.to_string())?;
        kept.map_or_else(
            || Ok(KnownTypes::default()),
            |kept| serde_json::from_str(&kept).map_err(|err| err.to_string()),
        )
    }

    async fn write(&self, key: &str, types: &KnownTypes) -> Result<(), String> {
        let kept = serde_json::to_string(types).map_err(|err| err.to_string())?;
        let written = self.cache.set(key, kept, KEPT_FOR).await;
        written.map_err(|err| err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PromMetricKind::{Counter, Gauge, Histogram, Summary};

    const DAY: i64 = KEPT_FOR.as_secs() as i64;

    fn sent(types: &[(&str, PromMetricKind)]) -> Vec<(String, PromMetadata)> {
        let sent = types.iter().map(|(family, kind)| {
            let metadata = PromMetadata {
                kind: Some(*kind),
                ..PromMetadata::default()
            };
            (family.to_string(), metadata)
        });
        sent.collect()
    }

    /// Programs of one project can give a name different types. The metric keeps the one it has
    /// while that is sent, and takes another when it no longer is.
    #[test]
    fn a_type_stays_while_it_is_sent_and_gives_way_to_another_afterwards() {
        let mut types = KnownTypes::default();
        for minute in 0..60 {
            let all = [("jobs", Counter), ("jobs", Summary), ("jobs", Gauge)];
            types.take_in(&sent(&all), minute * 60);
            assert_eq!(types.kind_of("jobs"), Some(Counter), "minute {minute}");
        }
        for (minutes, kind, expected) in [
            (60, Summary, Some(Counter)),
            (70, Summary, Some(Summary)),
            (71, Gauge, Some(Summary)),
            // A gauge is what its name is taken for, so nothing needs to be kept of it.
            (81, Gauge, None),
        ] {
            types.take_in(&sent(&[("jobs", kind)]), minutes * 60);
            assert_eq!(types.kind_of("jobs"), expected, "minute {minutes}");
        }
    }

    /// Of a project with thousands of metrics only those are kept whose names do not say what
    /// they are, and a type that is sent each minute is not written each minute.
    #[test]
    fn only_what_a_name_does_not_say_is_kept_and_only_what_changes_is_written() {
        let mut types = KnownTypes::default();
        let said_by_names = [("http_requests_total", Counter), ("queue_length", Gauge)];
        assert!(!types.take_in(&sent(&said_by_names), 0));
        assert_eq!(types, KnownTypes::default());

        let others = [
            ("ifHCInOctets", Counter),
            ("rpc_duration_seconds", Histogram),
            ("licenses_total", Gauge),
        ];
        let writes = (0..60_i64).filter(|minute| types.take_in(&sent(&others), *minute * 60));
        assert_eq!(writes.count(), 12);
        for (family, kind) in others {
            assert_eq!(types.kind_of(family), Some(kind));
        }
    }

    /// A project has room for some ten thousand types. A type leaves a day after it was last
    /// sent, and makes room for new ones.
    #[test]
    fn a_project_has_room_for_so_many_types_and_old_ones_make_room() {
        let bytes = |types: &KnownTypes| -> usize { types.0.keys().map(|f| bytes_of(f)).sum() };
        let many = |name: &str| {
            let families: Vec<String> = (0..20_000).map(|n| format!("{name}{n}")).collect();
            let types: Vec<_> = families.iter().map(|f| (f.as_str(), Counter)).collect();
            sent(&types)
        };
        let mut types = KnownTypes::default();
        types.take_in(&many("ifHCInOctets"), 0);
        let kept = types.0.len();
        assert!((10_000..20_000).contains(&kept), "{kept}");
        assert!(bytes(&types) <= MAX_BYTES);

        types.take_in(&many("ifInErrors"), DAY - 1);
        assert_eq!(types.kind_of("ifInErrors0"), None);
        assert_eq!(types.kind_of("ifHCInOctets0"), Some(Counter));

        types.take_in(&many("ifInErrors"), DAY);
        assert_eq!(types.kind_of("ifInErrors0"), Some(Counter));
        assert_eq!(types.kind_of("ifHCInOctets0"), None);
        assert!(bytes(&types) <= MAX_BYTES);
    }
}
