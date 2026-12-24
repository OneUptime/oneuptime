//! The deploys OneUptime sees in the telemetry it receives (Node's `TelemetryChangeDetector`
//! and `TelemetryChangeSignals`): a service that reports another `service.version`, and a
//! Kubernetes Deployment whose pods are of another ReplicaSet. Each is a change event of the
//! project, so it is on the service's charts and in front of OneUptime AI when it investigates,
//! without a pipeline that posts it.
//!
//! What each scope - a service in an environment, a Deployment - runs is kept a month, in
//! Valkey where there is one, under Node's keys. What this process saw within the last minute
//! asks nothing of it.
//!
//! What OneUptime itself changes is recorded by [`OwnChanges`].

mod active_version;
pub(crate) mod own_change_entries;
mod own_changes;

pub use own_changes::OwnChanges;

use crate::discovery::cloud_platform::is_trackable_version;
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::pipelines::trim_js;
use crate::service_resolution::truncate_utf16;
use crate::ttl_cache::TtlCache;
use active_version::{ActiveVersion, Report};
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_db_ch::change_events::{change_event_attr, ParsedChangeEventEntry};
use parking_lot::Mutex;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `MAX_TRACKED_VALUE_LENGTH`: the longest name and version told of.
const MAX_LENGTH: usize = 200;
/// `SEEN_TTL_IN_DAYS`: how long a scope that no longer reports is remembered.
const SCOPE_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long the server that took a scope from one version to the next keeps the others from
/// telling of it too: longer than any of them can hold on to what the scope ran before.
const TRANSITION_TTL: Duration = Duration::from_secs(60 * 60);
/// `ACTIVE_HEARTBEAT_REFRESH_IN_MS`.
const SEEN_FOR_MS: i64 = 60 * 1000;
/// `SEEN_MEMO_MAX_ENTRIES`.
const SEEN_MAX_ENTRIES: usize = 50_000;
/// `MAX_CHANGES_PER_SCOPE_PER_HOUR`: a service whose "version" is another with every pod (a
/// build's time, a host's name) is not deployed every minute.
const MAX_CHANGES_AN_HOUR: u64 = 6;
const HOUR: Duration = Duration::from_secs(60 * 60);
/// How many noisy scopes this process remembers it warned of.
const WARNED_MAX_ENTRIES: usize = 10_000;

const DEPLOYMENT: &str = "k8s.deployment.name";
const REPLICA_SET: &str = "k8s.replicaset.name";
const NAMESPACE: &str = "k8s.namespace.name";
const CLUSTER: &str = "k8s.cluster.name";
/// `ChangeEventAttribute.KubernetesClusterId`.
const CLUSTER_ID: &str = "oneuptime.kubernetes.cluster.id";

/// A batch's resource, as it may tell of a change.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sighting<'a> {
    pub(crate) project_id: &'a str,
    pub(crate) attributes: &'a [KeyValue],
    /// The id and the name of the service it is filed under, if it is.
    pub(crate) service: Option<(&'a str, &'a str)>,
    /// The Kubernetes cluster it was found to be of.
    pub(crate) kubernetes_cluster_id: Option<&'a str>,
    pub(crate) at: DateTime<Utc>,
}

/// A scope that runs something else than before.
struct Transition {
    previous: String,
    is_rollback: bool,
}

/// Finds the changes in what resources report.
pub(crate) struct ChangeDetector {
    shared: Arc<dyn CacheBackend>,
    /// What each scope runs, where there is no Valkey.
    local: LocalCacheBackend,
    /// When this process last told the shared state of a scope and what it reports.
    seen: Mutex<TtlCache<i64>>,
    /// The scopes with too many changes this process warned of within the hour.
    warned: Mutex<TtlCache<()>>,
}

impl ChangeDetector {
    /// A detector that shares what it knows through `shared` where that is Valkey.
    pub(crate) fn new(shared: Arc<dyn CacheBackend>) -> Self {
        Self {
            shared,
            local: LocalCacheBackend::new(SEEN_MAX_ENTRIES as u64),
            seen: Mutex::new(TtlCache::new(SEEN_MAX_ENTRIES)),
            warned: Mutex::new(TtlCache::new(WARNED_MAX_ENTRIES)),
        }
    }

    /// The changes `sighting` tells of first, on any server (`TelemetryChangeDetector.observe`).
    /// Never fails: without an answer from Valkey there are none, and it is logged.
    pub(crate) async fn changes(&self, sighting: &Sighting<'_>) -> Vec<ParsedChangeEventEntry> {
        let mut changes = Vec::new();
        if let Some((service_id, service_name)) = sighting.service {
            if let Some(version) = ServiceVersion::of(sighting.attributes) {
                let scope = scope_key(&[
                    "service-version",
                    sighting.project_id,
                    service_id,
                    &version.environment.to_lowercase(),
                ]);
                let deployed = self.transition(&scope, &version.version, sighting.at).await;
                changes.extend(deployed.map(|to| version.entry(service_name, to, sighting.at)));
            }
        }
        if let Some(rollout) = Rollout::of(sighting) {
            let cluster = match sighting.kubernetes_cluster_id {
                Some(id) => id.to_string(),
                None => format!("name:{}", rollout.cluster.to_lowercase()),
            };
            let scope = scope_key(&[
                "kubernetes-rollout",
                sighting.project_id,
                &cluster,
                &rollout.namespace,
                &rollout.deployment,
            ]);
            let rolled_out = self
                .transition(&scope, &rollout.replica_set, sighting.at)
                .await;
            changes.extend(rolled_out.map(|to| rollout.entry(sighting, to)));
        }
        changes
    }

    /// What `scope` ran before `value`, when this report is the one that says it runs that now
    /// and it changed no more often within the hour than anything is deployed.
    async fn transition(&self, scope: &str, value: &str, at: DateTime<Utc>) -> Option<Transition> {
        let found = match self.shared.as_valkey() {
            Some(valkey) => self.transition_in(valkey, scope, value, at).await,
            None => self.transition_in(&self.local, scope, value, at).await,
        };
        found.unwrap_or_else(|err| {
            tracing::debug!("a deploy or a rollout may go unrecorded: {err}");
            None
        })
    }

    async fn transition_in<C: CacheBackend + AtomicCacheBackend>(
        &self,
        cache: &C,
        scope: &str,
        value: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<Transition>, CacheError> {
        let at_ms = at.timestamp_millis();
        let seen_key = format!("{scope}:{value}");
        let seen = self.seen.lock().get(&seen_key, Instant::now());
        if seen.is_some_and(|seen| (at_ms - seen).abs() < SEEN_FOR_MS) {
            return Ok(None);
        }
        let state_key = format!("change-detection-latest-{scope}");
        // Again when another server changed the scope meanwhile.
        for _ in 0..2 {
            let Some(kept) = cache.get(&state_key).await? else {
                let first = written(&ActiveVersion::first(value, at_ms))?;
                if cache.set_if_absent(&state_key, first, SCOPE_TTL).await? {
                    self.remember(&seen_key, at_ms);
                    return Ok(None);
                }
                continue;
            };
            // What cannot be read says nothing of what ran before.
            let mut state = ActiveVersion::parse(&kept, at_ms)
                .unwrap_or_else(|| ActiveVersion::first(value, at_ms));
            let before = state.sequence;
            let report = state.report(value, at_ms);
            let next = written(&state)?;
            let Report::Runs {
                previous,
                is_rollback,
            } = report
            else {
                cache.set(&state_key, next, SCOPE_TTL).await?;
                if report == Report::Nothing {
                    self.remember(&seen_key, at_ms);
                }
                return Ok(None);
            };
            let claim = format!("change-detection-transition-{scope}:{before}");
            let is_first = cache
                .set_if_absent(&claim, value.to_string(), TRANSITION_TTL)
                .await?;
            if !is_first && cache.get(&claim).await?.as_deref() != Some(value) {
                continue;
            }
            // Also when another server tells of it: a report of the version before, which read
            // the state earlier, may have put that one back.
            cache.set(&state_key, next, SCOPE_TTL).await?;
            self.remember(&seen_key, at_ms);
            let is_told = is_first && self.is_within_the_hours_limit(cache, scope, at).await?;
            return Ok(is_told.then_some(Transition {
                previous,
                is_rollback,
            }));
        }
        Ok(None)
    }

    fn remember(&self, seen_key: &str, at_ms: i64) {
        let ttl = Duration::from_millis(SEEN_FOR_MS.unsigned_abs());
        self.seen.lock().set(seen_key, at_ms, ttl, Instant::now());
    }

    /// `isWithinHourlyBudget`.
    async fn is_within_the_hours_limit<C: AtomicCacheBackend>(
        &self,
        cache: &C,
        scope: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, CacheError> {
        let hour = at.timestamp() / 3600;
        let key = format!("change-detection-count-{scope}:{hour}");
        if cache.increment_with_expiry(&key, HOUR).await? <= MAX_CHANGES_AN_HOUR {
            return Ok(true);
        }
        let mut warned = self.warned.lock();
        if warned.get(scope, Instant::now()).is_none() {
            warned.set(scope, (), HOUR, Instant::now());
            tracing::warn!(
                "Change detection: a resource reported more than {MAX_CHANGES_AN_HOUR} new versions or ReplicaSets this hour; not recording more until the hour is over (scope {scope})."
            );
        }
        Ok(false)
    }
}

fn written(state: &ActiveVersion) -> Result<String, CacheError> {
    serde_json::to_string(state).map_err(|err| CacheError::Backend(err.to_string()))
}

/// `hashKeyParts`: a key of one length, whatever a sender's names hold.
fn scope_key(parts: &[&str]) -> String {
    let digest = hex::encode(Sha256::digest(json!(parts).to_string().as_bytes()));
    digest[..40].to_string()
}

/// `readResourceAttribute`: a text that is not blank, trimmed, or a number.
fn attribute(attributes: &[KeyValue], key: &str) -> Option<String> {
    attributes
        .iter()
        .filter(|attribute| attribute.key == key)
        .find_map(|attribute| match &attribute.value {
            AnyValue::String(text) => Some(trim_js(text).to_string()).filter(|t| !t.is_empty()),
            AnyValue::Int(_) | AnyValue::Double(_) => Some(attribute.value.to_attr_string()),
            _ => None,
        })
}

/// The first of `keys` that is there, cut to what is told of.
fn cut_attribute(attributes: &[KeyValue], keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| attribute(attributes, key))
        .map(|value| truncate_utf16(&value, MAX_LENGTH))
        .unwrap_or_default()
}

/// What a service's resource says of the version it runs (`ServiceVersionSignal`).
struct ServiceVersion {
    version: String,
    environment: String,
    commit: String,
    branch: String,
    repository: String,
}

impl ServiceVersion {
    /// None when it says no version that tells one deploy from the next.
    fn of(attributes: &[KeyValue]) -> Option<Self> {
        let version = attribute(attributes, change_event_attr::SERVICE_VERSION)
            .filter(|version| is_trackable_version(version))?;
        Some(Self {
            version,
            environment: cut_attribute(
                attributes,
                &[change_event_attr::ENVIRONMENT, "deployment.environment"],
            ),
            commit: cut_attribute(
                attributes,
                &[change_event_attr::COMMIT_SHA, "vcs.repository.ref.revision"],
            ),
            branch: cut_attribute(
                attributes,
                &[change_event_attr::BRANCH, "vcs.repository.ref.name"],
            ),
            repository: cut_attribute(attributes, &[change_event_attr::REPOSITORY_URL]),
        })
    }

    /// `buildServiceVersionChangeEntry`.
    fn entry(
        &self,
        service_name: &str,
        Transition {
            previous,
            is_rollback,
        }: Transition,
        at: DateTime<Utc>,
    ) -> ParsedChangeEventEntry {
        let version = &self.version;
        let name = match trim_js(service_name) {
            "" => "service",
            name => name,
        };
        let environment = match self.environment.as_str() {
            "" => String::new(),
            environment => format!(" in {environment}"),
        };
        let (title, description) = if is_rollback {
            (
                format!("Rolled back {name} to {version}"),
                format!("{name} rolled back to service.version {version}{environment}; it reported {previous} before. OneUptime recorded this from the service's telemetry."),
            )
        } else {
            (
                format!("Deployed {name} {version}"),
                format!("{name} started reporting service.version {version}{environment}; it reported {previous} before. OneUptime recorded this from the service's telemetry."),
            )
        };
        change_entry(
            at,
            is_rollback,
            title,
            description,
            [
                (change_event_attr::SOURCE, "service-version"),
                (change_event_attr::SERVICE_VERSION, version),
                (change_event_attr::PREVIOUS_VERSION, &previous),
                (change_event_attr::ENVIRONMENT, &self.environment),
                (change_event_attr::COMMIT_SHA, &self.commit),
                (change_event_attr::BRANCH, &self.branch),
                (change_event_attr::REPOSITORY_URL, &self.repository),
            ],
        )
    }
}

/// The Deployment and the ReplicaSet a resource's pod is of (`KubernetesRolloutSignal`).
struct Rollout {
    cluster: String,
    namespace: String,
    deployment: String,
    replica_set: String,
}

impl Rollout {
    /// None when it does not name both, or is a collector's view of the cluster: the rollouts
    /// of every Deployment would be filed under the agent that reads them
    /// (`isWorkloadServiceTelemetry`).
    fn of(sighting: &Sighting<'_>) -> Option<Self> {
        let attributes = sighting.attributes;
        let named = |key: &str| {
            attribute(attributes, key).filter(|name| name.encode_utf16().count() <= MAX_LENGTH)
        };
        let deployment = named(DEPLOYMENT)?;
        let replica_set = named(REPLICA_SET)?;
        if let Some((_, service_name)) = sighting.service {
            let is_the_workload_s = attribute(attributes, "telemetry.sdk.name").is_some()
                || trim_js(service_name).to_lowercase() == deployment.to_lowercase();
            if !is_the_workload_s {
                return None;
            }
        }
        Some(Self {
            cluster: cut_attribute(attributes, &[CLUSTER]),
            namespace: cut_attribute(attributes, &[NAMESPACE]),
            deployment,
            replica_set,
        })
    }

    /// `buildKubernetesRolloutChangeEntry`.
    fn entry(
        &self,
        sighting: &Sighting<'_>,
        Transition {
            previous,
            is_rollback,
        }: Transition,
    ) -> ParsedChangeEventEntry {
        let Self {
            deployment,
            replica_set,
            ..
        } = self;
        let workload = match self.namespace.as_str() {
            "" => deployment.clone(),
            namespace => format!("{namespace}/{deployment}"),
        };
        let cluster = match self.cluster.as_str() {
            "" => String::new(),
            cluster => format!(" in cluster {cluster}"),
        };
        let version = attribute(sighting.attributes, change_event_attr::SERVICE_VERSION)
            .filter(|version| is_trackable_version(version))
            .unwrap_or_default();
        let (title, description) = if is_rollback {
            (
                format!("Rolled back {workload}"),
                format!("Kubernetes deployment {workload}{cluster} rolled back to ReplicaSet {replica_set}; its pods ran {previous} before. OneUptime recorded this from the cluster's telemetry."),
            )
        } else {
            (
                format!("Rolled out {workload}"),
                format!("Kubernetes deployment {workload}{cluster} started a new ReplicaSet, {replica_set}; its pods ran {previous} before. A new ReplicaSet means a new pod template: a new image, a changed environment variable or config reference, or a restart. OneUptime recorded this from the cluster's telemetry."),
            )
        };
        change_entry(
            sighting.at,
            is_rollback,
            title,
            description,
            [
                (change_event_attr::SOURCE, "kubernetes"),
                (DEPLOYMENT, deployment),
                (REPLICA_SET, replica_set),
                ("oneuptime.change.previous_replicaset", &previous),
                (NAMESPACE, &self.namespace),
                (CLUSTER, &self.cluster),
                (
                    CLUSTER_ID,
                    sighting.kubernetes_cluster_id.unwrap_or_default(),
                ),
                (change_event_attr::SERVICE_VERSION, &version),
            ],
        )
    }
}

/// The event of a change, with those of `attributes` that say something.
fn change_entry<const N: usize>(
    at: DateTime<Utc>,
    is_rollback: bool,
    title: String,
    description: String,
    attributes: [(&str, &str); N],
) -> ParsedChangeEventEntry {
    let mut attributes: BTreeMap<String, String> = attributes
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    if is_rollback {
        attributes.insert(
            change_event_attr::IS_ROLLBACK.to_string(),
            "true".to_string(),
        );
    }
    ParsedChangeEventEntry {
        time: Some(at),
        event_type: if is_rollback {
            "rollback"
        } else {
            "deployment"
        }
        .to_string(),
        title,
        description,
        attributes,
    }
}

#[cfg(test)]
mod tests;
