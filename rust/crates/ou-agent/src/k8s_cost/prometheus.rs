//! The Prometheus that the memory peaks of containers are read from. An engine knows averages only,
//! and the average of an hour hides the moment in which a container ran out of memory.

use super::engine_pods::{beside_kubecost, named_by_pods, shown, usable, Place};
use super::engines::Engine;
use super::{
    attach_memory_peaks, build_memory_peak_promql, peak_key, K8sCostConfig,
    KubernetesCostAllocationIngestRow,
};
use crate::health::{CostPrometheusCluster, CostPrometheusHealth, HealthState};
use crate::k8s_logs::api::KubernetesApi;
use crate::trust::told;
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// The scrape job of the containers' figures in the Prometheus of this chart, of Kubecost and of
/// the community's chart.
const USUAL_JOB: &str = "kubernetes-nodes-cadvisor";

/// The labels under which a Prometheus with several clusters has their names: first the one that
/// OpenCost and Kubecost go by, unless they were told another.
const CLUSTER_LABELS: [&str; 2] = ["cluster_id", "cluster"];

/// How long a small question may take, and the one for an hour of every container.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);
const PEAKS_WITHIN: Duration = Duration::from_secs(120);

/// Maximum response body size read from a Prometheus query (32 MiB).
const MAX_PROMETHEUS_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// A Prometheus to read memory peaks from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Prometheus {
    url: String,
    /// Whose it is: `configured`, `bundled` or `engine`.
    origin: &'static str,
    /// Where its address was found.
    found_in: String,
    series: Series,
    /// What somebody who looks at it should know.
    note: Option<String>,
}

/// Which of its series are those of this cluster's containers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Series {
    pub(super) job: String,
    /// The label and the name that only this cluster's have, where there are several clusters.
    pub(super) cluster: Option<(String, String)>,
}

impl Series {
    fn of_usual_job(job: Option<&str>) -> Self {
        Self {
            job: job.unwrap_or(USUAL_JOB).to_string(),
            cluster: None,
        }
    }
}

/// Why a Prometheus has nothing to read for this cluster.
#[derive(Debug)]
struct Unfit {
    why: String,
    /// Whether it holds other clusters, and nobody knows which one is this.
    holds_others: bool,
}

impl From<String> for Unfit {
    fn from(why: String) -> Self {
        Self {
            why,
            holds_others: false,
        }
    }
}

/// What came of looking for a Prometheus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Found {
    prometheus: Option<Prometheus>,
    /// Why there is none.
    reasons: Vec<String>,
    /// Whether it is the one to read, and not only what there is for now.
    is_settled: bool,
}

/// Reads the memory peaks from the Prometheus that fits the engine in use.
#[derive(Debug)]
pub(super) struct MemoryPeaks {
    http: Client,
    api: Result<Arc<KubernetesApi>, String>,
    /// The Prometheus that `cost.engine.prometheusUrl` names.
    named: Option<String>,
    /// The Prometheus that the chart brought.
    bundled: Option<String>,
    /// The scrape job that `cost.engine.prometheusCadvisorJob` names.
    job: Option<String>,
    /// What OneUptime calls this cluster.
    cluster_name: String,
    found: Found,
    /// How long the one to read is good for, and how long none, or the second best.
    pub(super) good_for: Duration,
    pub(super) look_again_after: Duration,
    /// The engine that it was looked for, and when.
    looked_for: Option<(String, Option<&'static str>, Instant)>,
}

impl MemoryPeaks {
    pub(super) fn new(
        cfg: &K8sCostConfig,
        http: Client,
        api: Result<Arc<KubernetesApi>, String>,
    ) -> Self {
        let address = cfg.prometheus_url.as_deref().map(usable);
        if let Some(Err(why)) = address {
            warn!(why, "cost.engine.prometheusUrl is not an address that the agent can ask; the memory peaks come from elsewhere");
        }
        let url = address.and_then(Result::ok);
        let (bundled, named) = if cfg.prometheus_bundled {
            (url, None)
        } else {
            (None, url)
        };
        Self {
            http,
            api,
            named,
            bundled,
            job: cfg.cadvisor_job.clone(),
            cluster_name: cfg.cluster_name.clone(),
            found: Found::default(),
            good_for: Duration::from_secs(60 * 60),
            look_again_after: Duration::from_secs(10 * 60),
            looked_for: None,
        }
    }

    /// Looks for the Prometheus of `engine`: at once for another engine than the last time, from
    /// time to time for the same one.
    pub(super) async fn look_when_due(&mut self, engine: &Engine, health: &HealthState) {
        let (url, kind) = (engine.client.base_url.clone(), engine.client.engine_kind());
        let last = self.looked_for.as_ref();
        let last = last.filter(|(of, of_kind, _)| *of == url && *of_kind == kind);
        let good_for = if self.found.is_settled {
            self.good_for
        } else if self.named.is_some() {
            // The hours that come go without peaks until it answers, and only it is asked.
            Duration::ZERO
        } else {
            self.look_again_after
        };
        let is_same_engine = last.is_some();
        if last.is_some_and(|(.., at)| at.elapsed() < good_for) {
            self.tell_health(health);
            return;
        }
        let found = self.look(engine, is_same_engine).await;
        self.looked_for = Some((url, kind, Instant::now()));
        // Said when it changes, and not every ten minutes.
        if found != self.found || !is_same_engine {
            tell(&found);
        }
        self.found = found;
        self.tell_health(health);
    }

    async fn look(&self, engine: &Engine, is_same_engine: bool) -> Found {
        if let Some(url) = &self.named {
            return self.look_at_the_named_one(url, engine).await;
        }
        let brought = self.bundled.as_ref();
        // The chart brought it for the OpenCost that it brought.
        if let Some(url) = brought.filter(|_| !engine.is_clusters_own()) {
            return Found {
                prometheus: Some(self.bundled_at(url, None)),
                is_settled: true,
                ..Found::default()
            };
        }
        let mut reasons = Vec::new();
        let mut holds_others = false;
        let own = self.own_of(engine, &mut reasons, &mut holds_others).await;
        if own.is_some() {
            return Found {
                prometheus: own,
                is_settled: true,
                ..Found::default()
            };
        }
        let why = reasons.join("; ");
        // One that answered before may only start again.
        let before = self
            .found
            .prometheus
            .clone()
            .filter(|before| is_same_engine && !holds_others && before.origin == "engine");
        let second_best = match (before, &self.bundled) {
            (Some(before), _) => Some(Prometheus {
                note: Some(format!("its last check failed ({why})")),
                ..before
            }),
            (None, Some(url)) => {
                let note = format!("the engine's own Prometheus was not found ({why})");
                Some(self.bundled_at(url, Some(note)))
            }
            (None, None) => None,
        };
        Found {
            reasons: if second_best.is_some() {
                Vec::new()
            } else {
                reasons
            },
            prometheus: second_best,
            is_settled: false,
        }
    }

    /// The Prometheus that somebody chose is read whatever the engine, and also when it does not
    /// answer now. Only one that would mix the containers of several clusters is not.
    async fn look_at_the_named_one(&self, url: &str, engine: &Engine) -> Found {
        let place = Place {
            url: url.to_string(),
            found_in: "cost.engine.prometheusUrl".to_string(),
            ..Place::default()
        };
        let (series, note) = match self.series_at(&place, engine).await {
            Ok(series) => (series, None),
            Err(unfit) if unfit.holds_others => {
                let reasons = vec![format!("{url} (cost.engine.prometheusUrl) {}", unfit.why)];
                return Found {
                    reasons,
                    ..Found::default()
                };
            }
            Err(unfit) => {
                let series = Series::of_usual_job(self.job.as_deref());
                (series, Some(format!("it {}", unfit.why)))
            }
        };
        Found {
            is_settled: note.is_none(),
            prometheus: Some(Prometheus {
                url: place.url,
                origin: "configured",
                found_in: place.found_in,
                series,
                note,
            }),
            reasons: Vec::new(),
        }
    }

    fn bundled_at(&self, url: &str, note: Option<String>) -> Prometheus {
        Prometheus {
            url: url.to_string(),
            origin: "bundled",
            found_in: "the chart's own Prometheus".to_string(),
            series: Series::of_usual_job(self.job.as_deref()),
            note,
        }
    }

    /// The Prometheus that `engine` reads, once it answers for this cluster's containers. Adds to
    /// `reasons` why the ones before it were passed over.
    async fn own_of(
        &self,
        engine: &Engine,
        reasons: &mut Vec<String>,
        holds_others: &mut bool,
    ) -> Option<Prometheus> {
        let api = match &self.api {
            Ok(api) => api,
            Err(why) => {
                reasons.push(why.clone());
                return None;
            }
        };
        let Some((namespace, name)) = engine.place() else {
            let url = shown(&engine.client.base_url);
            reasons.push(format!("{url} names no Service of this cluster, so there are no pods that name the Prometheus"));
            return None;
        };
        let (mut places, why_not) = named_by_pods(api, &namespace, &name).await;
        reasons.extend(why_not);
        let is_kubecost = engine.client.engine_kind() == Some("Kubecost");
        if is_kubecost {
            let are_none = places.is_empty();
            if are_none {
                reasons.push("Kubecost 3 reads none".to_string());
            }
            match beside_kubecost(api, &namespace).await {
                Ok(beside) => places.extend(beside),
                Err(why) if are_none => reasons.push(why),
                Err(_) => {}
            }
        }
        let mut tried = BTreeSet::new();
        for place in places {
            if !tried.insert(place.url.clone()) {
                continue;
            }
            match self.series_at(&place, engine).await {
                Ok(series) => {
                    return Some(Prometheus {
                        url: place.url,
                        origin: "engine",
                        found_in: place.found_in,
                        series,
                        note: None,
                    })
                }
                Err(unfit) => {
                    *holds_others |= unfit.holds_others;
                    reasons.push(format!("{} ({}) {}", place.url, place.found_in, unfit.why));
                }
            }
        }
        None
    }

    /// Asks the Prometheus at `place` which of its series are those of this cluster's containers.
    async fn series_at(&self, place: &Place, engine: &Engine) -> Result<Series, Unfit> {
        let own_label = place.cluster_label.as_deref();
        let labels: Vec<&str> = own_label
            .into_iter()
            .chain(
                CLUSTER_LABELS
                    .into_iter()
                    .filter(|label| Some(*label) != own_label),
            )
            .collect();
        let question = format!(
            r#"count by (job, {}) (container_memory_working_set_bytes{{container!="",container!="POD"}})"#,
            labels.join(", ")
        );
        let groups = ask(&self.http, &place.url, &question, None, ANSWER_WITHIN).await?;
        let names = [
            place.cluster.as_deref().unwrap_or_default(),
            engine.cluster.as_str(),
            self.cluster_name.as_str(),
        ];
        choose(&groups, self.job.as_deref(), &labels, &names)
    }

    /// Whose Prometheus the peaks come from, as OneUptime is told: `engine`, `bundled`,
    /// `configured` or nothing.
    pub(super) fn origin(&self) -> &'static str {
        let prometheus = self.found.prometheus.as_ref();
        prometheus.map_or("", |prometheus| prometheus.origin)
    }

    /// Adds the memory peaks of the hour from `start` to `end` to its `rows`. Its costs do not wait
    /// for them.
    pub(super) async fn add_to(
        &self,
        rows: &mut [KubernetesCostAllocationIngestRow],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) {
        let Some(prometheus) = &self.found.prometheus else {
            return;
        };
        let Prometheus { url, series, .. } = prometheus;
        let peaks = match &prometheus.note {
            // Until it has answered, nobody knows whether it holds other clusters too.
            Some(note) if prometheus.origin == "configured" => Err(note.clone()),
            _ => peaks_of(&self.http, url, series, start, end).await,
        };
        match peaks {
            Ok(peaks) => attach_memory_peaks(rows, &peaks),
            Err(error) => {
                warn!(
                    prometheus = url,
                    error, "the memory peaks could not be read; the hour is sent without them"
                );
            }
        }
    }

    fn tell_health(&self, health: &HealthState) {
        let prometheus = self.found.prometheus.as_ref();
        let reasons = self.found.reasons.join("; ");
        health.set_cost_prometheus(
            prometheus.map(|prometheus| prometheus.url.clone()),
            prometheus.map(|prometheus| CostPrometheusHealth {
                origin: prometheus.origin.to_string(),
                source: prometheus.found_in.clone(),
                cadvisor_job: prometheus.series.job.clone(),
                note: prometheus.note.clone(),
                cluster: prometheus
                    .series
                    .cluster
                    .clone()
                    .map(|(label, value)| CostPrometheusCluster { label, value }),
            }),
            (!reasons.is_empty()).then_some(reasons),
        );
    }
}

/// Says which Prometheus is read, or why there is none.
fn tell(found: &Found) {
    let Some(prometheus) = &found.prometheus else {
        let reasons = found.reasons.join("; ");
        warn!(reasons, "found no Prometheus to read memory peaks from, so there is no advice on memory; cost.engine.prometheusUrl names one");
        return;
    };
    let Series { job, cluster } = &prometheus.series;
    info!(
        url = prometheus.url,
        origin = prometheus.origin,
        found_in = prometheus.found_in,
        job,
        ?cluster,
        note = prometheus.note,
        "reading memory peaks from this Prometheus"
    );
}

/// The memory peak of each container of `series` in the hour from `start` to `end`, as the
/// Prometheus at `url` has it.
pub(super) async fn peaks_of(
    http: &Client,
    url: &str,
    series: &Series,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<HashMap<String, f64>, String> {
    let cluster = series.cluster.as_ref();
    let cluster = cluster.map(|(label, name)| (label.as_str(), name.as_str()));
    let seconds = (end - start).num_seconds().max(1);
    let question = build_memory_peak_promql(&series.job, cluster, seconds);
    // As of the end of the hour, which was some minutes ago.
    let answers = ask(http, url, &question, Some(end), PEAKS_WITHIN).await?;
    let mut peaks = HashMap::new();
    for (labels, peak) in answers {
        let text = |name: &str| labels[name].as_str().unwrap_or_default();
        let (namespace, pod, container) = (text("namespace"), text("pod"), text("container"));
        if peak >= 0.0 && !namespace.is_empty() && !pod.is_empty() && !container.is_empty() {
            peaks.insert(peak_key(namespace, pod, container), peak);
        }
    }
    Ok(peaks)
}

/// What the Prometheus at `url` answers to `question`: the labels and the number of each series.
async fn ask(
    http: &Client,
    url: &str,
    question: &str,
    at: Option<DateTime<Utc>>,
    within: Duration,
) -> Result<Vec<(Value, f64)>, String> {
    let request = http.get(format!("{url}/api/v1/query")).timeout(within);
    let request = request.query(&[("query", question)]);
    let request = match at {
        Some(at) => request.query(&[("time", at.timestamp())]),
        None => request,
    };
    let failed = |error: reqwest::Error| format!("did not answer: {}", told(&error.without_url()));
    let mut answer = request.send().await.map_err(failed)?;
    let status = answer.status();
    if answer
        .content_length()
        .is_some_and(|len| len as usize > MAX_PROMETHEUS_RESPONSE_BYTES)
    {
        return Err(format!(
            "answered with more than {MAX_PROMETHEUS_RESPONSE_BYTES} bytes"
        ));
    }
    let mut raw = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(failed)? {
        if raw.len().saturating_add(chunk.len()) > MAX_PROMETHEUS_RESPONSE_BYTES {
            return Err(format!(
                "answered with more than {MAX_PROMETHEUS_RESPONSE_BYTES} bytes"
            ));
        }
        raw.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&raw);
    if !status.is_success() {
        let text: String = text.trim().chars().take(200).collect();
        let answered = format!("answered HTTP {status} {}", without_quotes(&text));
        return Err(answered.trim_end().to_string());
    }
    let mut answer: Value = serde_json::from_str(&text)
        .map_err(|_| "answered with something that is not Prometheus's JSON".to_string())?;
    let Some(Value::Array(series)) = answer.pointer_mut("/data/result").map(Value::take) else {
        let error = without_quotes(answer["error"].as_str().unwrap_or("no result"));
        return Err(format!("did not answer the question: {error}"));
    };
    let series = series.into_iter().filter_map(|mut series| {
        let number: f64 = series["value"][1].as_str()?.parse().ok()?;
        number
            .is_finite()
            .then(|| (series["metric"].take(), number))
    });
    Ok(series.collect())
}

/// `text` as `troubleshoot.sh` can show it, which reads a note up to the next double quote.
fn without_quotes(text: &str) -> String {
    text.replace('"', "'")
}

/// Which series are those of this cluster's containers, of `groups` with their labels and the
/// number of containers. `job` is the scrape job that the settings name, `labels` those that may
/// tell clusters apart, `names` what this cluster may be called.
fn choose(
    groups: &[(Value, f64)],
    job: Option<&str>,
    labels: &[&str],
    names: &[&str],
) -> Result<Series, Unfit> {
    let text = |group: &Value, label: &str| group[label].as_str().unwrap_or_default().to_string();
    let mut jobs: BTreeMap<String, f64> = BTreeMap::new();
    for (group, containers) in groups {
        *jobs.entry(text(group, "job")).or_default() += containers;
    }
    // The one with the most containers, and of two alike the first by name.
    let most = jobs
        .iter()
        .rev()
        .max_by(|one, other| one.1.total_cmp(other.1));
    let Some((most, _)) = most else {
        let why = "has no memory figures of containers (container_memory_working_set_bytes)";
        return Err(why.to_string().into());
    };
    let job = match job {
        None if jobs.contains_key(USUAL_JOB) => USUAL_JOB,
        None => most.as_str(),
        Some(job) if jobs.contains_key(job) => job,
        Some(job) => {
            let jobs: Vec<&str> = jobs.keys().map(String::as_str).collect();
            let jobs = jobs.join(", ");
            return Err(format!("has no memory figures of containers under the job {job} (cost.engine.prometheusCadvisorJob), only under {jobs}").into());
        }
    };
    for label in labels {
        let of_job = groups.iter().filter(|(group, _)| text(group, "job") == job);
        let clusters: BTreeSet<String> = of_job.map(|(group, _)| text(group, label)).collect();
        if clusters.len() < 2 {
            continue;
        }
        let is_here = |name: &&&str| !name.is_empty() && clusters.contains(**name);
        if let Some(name) = names.iter().find(is_here) {
            return Ok(Series {
                job: job.to_string(),
                cluster: Some(((*label).to_string(), (*name).to_string())),
            });
        }
        let some = clusters.iter().map(|name| match name.as_str() {
            "" => "no name",
            name => name,
        });
        let some: Vec<&str> = some.take(5).collect();
        let (count, some) = (clusters.len(), some.join(", "));
        let names: BTreeSet<&str> = names
            .iter()
            .copied()
            .filter(|name| !name.is_empty())
            .collect();
        let names = names.into_iter().collect::<Vec<_>>().join(" or ");
        return Err(Unfit {
            why: format!("holds the containers of {count} clusters ({label}: {some}), and none of them is called {names}"),
            holds_others: true,
        });
    }
    Ok(Series {
        job: job.to_string(),
        cluster: None,
    })
}
