//! What a resource AI agent tells OneUptime about its resource beyond its configuration (Node's
//! `agents/ResourceAIAgent/Posture.ts`): what its executor last saw - the resource's version,
//! whether it answered and why not, facts of its own, targets it never changes. OneUptime shows
//! it on the resource's AI agent page.
//!
//! The executor's look can be slow (a resource that does not answer), so each is bounded by
//! [`DEFAULT_PROBE_TIMEOUT`] - one that takes longer is an unreachable resource, saying so - and
//! its answer is reused for [`DEFAULT_PROBE_REFRESH`]: the agent looks once before it registers,
//! then again every minute on a task of its own, so no heartbeat and no command waits for it.
//!
//! The Database, Cloud, XCP-ng, Proxmox, OpenStack, Ceph and Host executors look, and those of
//! the container engines (Node's other executors' looks are not ported yet). An executor that has
//! no look of its own ported reports none: its posture says what its configuration says, and
//! OneUptime does not show it as unable to reach its resource.

use crate::docker_ai::{is_container_engine, EngineLook};
use crate::resource_ai::{
    merge_targets, ResourceAiConfig, MAX_POSTURE_LIST_ENTRIES, MAX_POSTURE_STRING_LENGTH,
};
use ou_config::EnvSource;
use ou_resource_policy::types::AiResourceType;
use serde_json::{Map, Number, Value};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// How long a look's answer is reused before the executor is asked again.
pub const DEFAULT_PROBE_REFRESH: Duration = Duration::from_secs(60);
/// How long one look may take before the resource counts as unreachable.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// What an executor answered (Node's `ResourcePostureProbe`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RawProbe {
    pub tool_version: Option<String>,
    pub reachable: bool,
    pub reach_error: Option<String>,
    /// Scalars only are kept.
    pub details: Vec<(String, Value)>,
    pub protected_targets: Vec<String>,
}

/// A look's answer with every field present and bounded (Node's `NormalizedProbe`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NormalizedProbe {
    pub tool_version: Option<String>,
    pub reachable: bool,
    pub reach_error: Option<String>,
    pub details: Map<String, Value>,
    pub protected_targets: Vec<String>,
}

fn utf16_prefix(text: &str, max: usize) -> &str {
    ou_database_agent::js::utf16_prefix(text, max)
}

/// `capString`: trimmed and capped, or none.
pub fn cap_string(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    (!trimmed.is_empty()).then(|| utf16_prefix(trimmed, MAX_POSTURE_STRING_LENGTH).to_string())
}

/// `readDetails`: strings (capped), finite numbers, booleans and nulls, at most
/// [`MAX_POSTURE_LIST_ENTRIES`] of them, by keys of at most [`MAX_POSTURE_STRING_LENGTH`].
pub fn read_details(entries: impl IntoIterator<Item = (String, Value)>) -> Map<String, Value> {
    let mut details = Map::new();
    for (key, entry) in entries {
        if key.is_empty() || key.encode_utf16().count() > MAX_POSTURE_STRING_LENGTH {
            continue;
        }
        if details.len() >= MAX_POSTURE_LIST_ENTRIES && !details.contains_key(&key) {
            continue;
        }
        let kept = match entry {
            Value::String(text) => {
                Value::String(utf16_prefix(&text, MAX_POSTURE_STRING_LENGTH).to_string())
            }
            Value::Number(number) if number.as_f64().is_some_and(f64::is_finite) => {
                Value::Number(number)
            }
            Value::Bool(_) | Value::Null => entry,
            _ => continue,
        };
        details.insert(key, kept);
    }
    details
}

/// A JavaScript number as JSON: a whole number as an integer, as Node wrote it.
pub fn json_number(number: f64) -> Value {
    if number.is_finite() && number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        Value::Number(Number::from(number as i64))
    } else {
        Number::from_f64(number).map_or(Value::Null, Value::Number)
    }
}

/// `normalizeProbe`: an executor's answer, read defensively. Anything but a reachable answer is
/// unreachable, with a reason.
pub fn normalize_probe(raw: RawProbe) -> NormalizedProbe {
    let reachable = raw.reachable;
    NormalizedProbe {
        tool_version: cap_string(raw.tool_version.as_deref()),
        reachable,
        reach_error: if reachable {
            None
        } else {
            Some(cap_string(raw.reach_error.as_deref()).unwrap_or_else(|| {
                "The agent could not tell whether it can reach the resource.".to_string()
            }))
        },
        details: read_details(raw.details),
        protected_targets: merge_targets(&[&raw
            .protected_targets
            .into_iter()
            .filter(|entry| entry.trim().encode_utf16().count() <= MAX_POSTURE_STRING_LENGTH)
            .collect::<Vec<_>>()]),
    }
}

/// A time limit in words: `15s`, `50ms`.
pub(crate) fn shown_limit(limit: Duration) -> String {
    if limit >= Duration::from_secs(1) {
        format!("{}s", limit.as_secs_f64().round())
    } else {
        format!("{}ms", limit.as_millis())
    }
}

/// A look bounded by `timeout`: one that takes longer is an unreachable resource.
pub async fn probe_within(
    timeout: Duration,
    look: impl Future<Output = RawProbe>,
) -> NormalizedProbe {
    match tokio::time::timeout(timeout, look).await {
        Ok(raw) => normalize_probe(raw),
        Err(_) => normalize_probe(RawProbe {
            reachable: false,
            reach_error: Some(format!(
                "Checking the resource took longer than {}, so it counts as unreachable for now.",
                shown_limit(timeout)
            )),
            ..RawProbe::default()
        }),
    }
}

/// Whether the executor of `resource_type` has a look ported: the Database, Cloud, XCP-ng,
/// Proxmox, OpenStack, Ceph and Host executors, and those of the container engines.
pub fn has_probe(resource_type: Option<AiResourceType>) -> bool {
    match resource_type {
        Some(
            AiResourceType::DatabaseServer
            | AiResourceType::XcpNgPool
            | AiResourceType::ProxmoxCluster
            | AiResourceType::CephCluster
            | AiResourceType::OpenStackCloud
            | AiResourceType::Host,
        ) => true,
        Some(resource_type) => {
            is_container_engine(resource_type)
                || ou_resource_policy::cloud_catalog::CloudProvider::of(resource_type).is_some()
        }
        None => false,
    }
}

/// The executor's look at its resource, or `None` for an executor without one and for a
/// container engine's, whose looks remember one another ([`EngineLook`]).
pub async fn probe_executor(config: &ResourceAiConfig, env: &EnvSource) -> Option<RawProbe> {
    let resource_type = config.resource_type?;
    if ou_resource_policy::cloud_catalog::CloudProvider::of(resource_type).is_some() {
        return Some(crate::cloud_ai::posture::probe_posture(config, env).await);
    }
    match resource_type {
        AiResourceType::XcpNgPool => Some(crate::xcp_ng_ai::probe_posture(config, env).await),
        AiResourceType::Host => Some(crate::host_ai::probe_posture(config, env).await),
        AiResourceType::ProxmoxCluster => Some(crate::proxmox_ai::probe_posture(config, env).await),
        AiResourceType::CephCluster => Some(crate::ceph_ai::probe_posture(env).await),
        AiResourceType::OpenStackCloud => {
            Some(crate::openstack_ai::probe_posture(config, env).await)
        }
        AiResourceType::DatabaseServer => {
            let probe = crate::database_ai::DatabaseExecutor::new()
                .probe_posture(env)
                .await;
            Some(RawProbe {
                tool_version: probe.tool_version,
                reachable: probe.reachable,
                reach_error: probe.reach_error,
                details: probe
                    .details
                    .into_iter()
                    .map(|(key, value)| (key, json_of(value)))
                    .collect(),
                protected_targets: Vec::new(),
            })
        }
        _ => None,
    }
}

/// A database driver's scalar as JSON.
fn json_of(value: crate::database_ai::value::Val) -> Value {
    use crate::database_ai::value::Val;
    match value {
        Val::Null => Value::Null,
        Val::Bool(flag) => Value::Bool(flag),
        Val::Num(number) => json_number(number),
        Val::Str(text) => Value::String(text),
        other => Value::String(other.text()),
    }
}

/// Looks the agent's executor takes at its resource, and the last answer.
#[derive(Debug, Clone)]
pub struct PostureProber {
    config: Arc<ResourceAiConfig>,
    env: EnvSource,
    timeout: Duration,
    latest: Arc<parking_lot::Mutex<Option<NormalizedProbe>>>,
    /// The looks at a container engine.
    engine: Option<EngineLook>,
}

impl PostureProber {
    /// The prober of an agent with this configuration (the resource it serves, by its type and
    /// identifier) and environment.
    pub fn new(config: &ResourceAiConfig, env: &EnvSource) -> Self {
        Self {
            config: Arc::new(config.clone()),
            env: env.clone(),
            timeout: DEFAULT_PROBE_TIMEOUT,
            latest: Arc::new(parking_lot::Mutex::new(None)),
            engine: EngineLook::new(config, env),
        }
    }

    /// The same, with another bound on one look (tests).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The same, asking `program` in place of a container engine's CLI (tests).
    #[cfg(test)]
    pub(crate) fn starting(mut self, program: &str) -> Self {
        self.engine = self.engine.map(|engine| engine.starting(program));
        self
    }

    /// The last answer: `None` before the first look, and always for an executor without one.
    pub fn latest(&self) -> Option<NormalizedProbe> {
        self.latest.lock().clone()
    }

    /// One look now, its answer kept.
    pub async fn refresh(&self) -> Option<NormalizedProbe> {
        if !has_probe(self.config.resource_type) {
            return None;
        }
        let config = Arc::clone(&self.config);
        let (env, engine) = (self.env.clone(), self.engine.clone());
        let answer = probe_within(self.timeout, async move {
            match engine {
                Some(engine) => engine.take().await,
                None => probe_executor(&config, &env).await.unwrap_or_default(),
            }
        })
        .await;
        *self.latest.lock() = Some(answer.clone());
        Some(answer)
    }

    /// A look every `every`, until `shutdown` says stop.
    pub async fn refresh_every(
        &self,
        every: Duration,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) {
        if !has_probe(self.config.resource_type) {
            return;
        }
        loop {
            tokio::select! {
                _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => return,
                _ = tokio::time::sleep(every) => {}
            }
            self.refresh().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_answer_is_read_defensively_and_bounded() {
        let long = "v".repeat(400);
        let normalized = normalize_probe(RawProbe {
            tool_version: Some(format!("  {long}  ")),
            reachable: false,
            reach_error: Some("   ".to_string()),
            details: vec![
                ("serverVersion".to_string(), json!("16.4")),
                ("port".to_string(), json!(5432)),
                ("nested".to_string(), json!({"a": 1})),
                (String::new(), json!(1)),
                ("list".to_string(), json!([1])),
            ],
            protected_targets: vec![" a ".to_string(), "a".to_string(), "x".repeat(300)],
        });
        assert_eq!(normalized.tool_version.as_deref().map(str::len), Some(256));
        assert_eq!(
            normalized.reach_error.as_deref(),
            Some("The agent could not tell whether it can reach the resource.")
        );
        assert_eq!(
            Value::Object(normalized.details),
            json!({"serverVersion": "16.4", "port": 5432})
        );
        assert_eq!(normalized.protected_targets, vec!["a".to_string()]);
        assert_eq!(json_number(5432.0), json!(5432));
        assert_eq!(json_number(0.5), json!(0.5));
    }

    #[tokio::test]
    async fn a_look_that_takes_too_long_is_an_unreachable_resource() {
        let answer = probe_within(Duration::from_millis(20), async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            RawProbe {
                reachable: true,
                ..RawProbe::default()
            }
        })
        .await;
        assert!(!answer.reachable);
        assert_eq!(
            answer.reach_error.as_deref(),
            Some(
                "Checking the resource took longer than 20ms, so it counts as unreachable for now."
            )
        );
        // An agent without a look of its own reports none.
        let env = EnvSource::new();
        let prober = PostureProber::new(&ResourceAiConfig::from_env(&env, None), &env);
        assert_eq!(prober.refresh().await, None);
        assert_eq!(prober.latest(), None);
    }
}
