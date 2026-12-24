//! Follows the cluster's pods: lists them once, then watches what changes.

use super::api::KubernetesApi;
use super::pods::{parse_pod, K8sPodSummary};
use super::shipper::Standing;
use super::Pace;
use crate::trust::told;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout_at, Instant};
use tracing::{debug, warn};

/// What became of a pod.
#[derive(Debug)]
pub(super) enum PodNews {
    /// The pod as it is now.
    Is(Box<K8sPodSummary>),
    /// The pod with this UID is gone.
    Gone(String),
    /// All pods there are, by their UIDs: every other one is gone.
    All(HashSet<String>),
}

/// Whoever wants to hear of the pods has gone.
struct NobodyListens;

/// Why a watch ended.
enum WatchEnd {
    /// Its time was over; the next one goes on from this version.
    Over(String),
    /// The API keeps the changes since its version no longer: the pods are listed anew.
    Expired,
    /// It broke off; the next one goes on from this version.
    Broken(String, String),
}

/// Follows the pods of the whole cluster.
#[derive(Debug)]
pub(super) struct PodWatch {
    pub(super) api: Arc<KubernetesApi>,
    pub(super) standing: Arc<Standing>,
    pub(super) pace: Pace,
    pub(super) news: mpsc::Sender<PodNews>,
}

impl PodWatch {
    /// Tells the news until nobody listens.
    pub(super) async fn run(self) {
        let mut version: Option<String> = None;
        let mut failures = 0;
        loop {
            let failed = match version.take() {
                None => match self.list().await {
                    Ok(Ok(listed)) => {
                        version = Some(listed);
                        None
                    }
                    Ok(Err(error)) => Some(error),
                    Err(NobodyListens) => return,
                },
                Some(from) => {
                    let began = Instant::now();
                    match self.watch(from).await {
                        Ok(WatchEnd::Over(at)) => {
                            version = Some(at);
                            sleep(self.pace.first_pause.saturating_sub(began.elapsed())).await;
                            None
                        }
                        Ok(WatchEnd::Expired) => {
                            debug!("the watch of the pods expired; listing them anew");
                            sleep(self.pace.first_pause).await;
                            None
                        }
                        Ok(WatchEnd::Broken(at, error)) => {
                            version = Some(at);
                            Some(error)
                        }
                        Err(NobodyListens) => return,
                    }
                }
            };
            match failed {
                None => failures = 0,
                Some(error) => {
                    failures += 1;
                    warn!(
                        error,
                        failures, "reading the cluster's pods failed; will retry"
                    );
                    self.standing.pods(Some(error));
                    sleep(self.pace.pause_after(failures)).await;
                }
            }
        }
    }

    async fn tell(&self, news: PodNews) -> Result<(), NobodyListens> {
        self.news.send(news).await.map_err(|_| NobodyListens)
    }

    /// Lists all pods and gives the version of the list.
    async fn list(&self) -> Result<Result<String, String>, NobodyListens> {
        let mut all = HashSet::new();
        let mut next = String::new();
        loop {
            let page = match self.api.pods(&next).await {
                Ok(page) => page,
                Err(error) => return Ok(Err(error.message)),
            };
            for pod in page.pods {
                all.insert(pod.pod_uid.clone());
                self.tell(PodNews::Is(Box::new(pod))).await?;
            }
            if page.next.is_empty() {
                self.tell(PodNews::All(all)).await?;
                self.standing.pods(None);
                return Ok(Ok(page.version));
            }
            next = page.next;
        }
    }

    /// Watches the pods from `version` on.
    async fn watch(&self, mut version: String) -> Result<WatchEnd, NobodyListens> {
        let watch_for = self.pace.watch_for;
        // The API ends it by itself; a little later it is given up.
        let until = Instant::now() + watch_for + self.pace.last_lines_within;
        let mut changes = match self.api.watch_pods(&version, watch_for).await {
            Ok(changes) => changes,
            Err(error) if error.status == Some(reqwest::StatusCode::GONE) => {
                return Ok(WatchEnd::Expired)
            }
            Err(error) => return Ok(WatchEnd::Broken(version, error.message)),
        };
        self.standing.pods(None);
        let mut line: Vec<u8> = Vec::new();
        loop {
            let chunk = match timeout_at(until, changes.chunk()).await {
                Ok(Ok(Some(chunk))) => chunk,
                Ok(Ok(None)) | Err(_) => return Ok(WatchEnd::Over(version)),
                Ok(Err(error)) => return Ok(WatchEnd::Broken(version, told(&error))),
            };
            let mut rest = &chunk[..];
            while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
                line.extend_from_slice(&rest[..end]);
                rest = &rest[end + 1..];
                let change = serde_json::from_slice::<Value>(&std::mem::take(&mut line));
                match change.as_ref().map(Change::of) {
                    Ok(Change::Pod(at, news)) => {
                        if let Some(news) = news {
                            self.tell(news).await?;
                        }
                        version = at.unwrap_or(version);
                    }
                    Ok(Change::Expired) => return Ok(WatchEnd::Expired),
                    Ok(Change::Error(error)) => return Ok(WatchEnd::Broken(version, error)),
                    Err(error) => {
                        let error = format!("k8s watch json failed: {error}");
                        return Ok(WatchEnd::Broken(version, error));
                    }
                }
            }
            line.extend_from_slice(rest);
        }
    }
}

/// One line of a watch.
enum Change {
    /// The version it stands for, and the news of a pod in it, if any.
    Pod(Option<String>, Option<PodNews>),
    Expired,
    Error(String),
}

impl Change {
    fn of(change: &Value) -> Self {
        let object = &change["object"];
        let news = match change["type"].as_str().unwrap_or_default() {
            "ADDED" | "MODIFIED" => parse_pod(object).map(|pod| PodNews::Is(Box::new(pod))),
            "DELETED" => parse_pod(object).map(|pod| PodNews::Gone(pod.pod_uid)),
            "ERROR" if object["code"].as_u64() == Some(410) => return Self::Expired,
            "ERROR" => {
                let said = object["message"].as_str().unwrap_or("no reason given");
                return Self::Error(format!("k8s watch pods failed: {said}"));
            }
            _ => None,
        };
        let version = object["metadata"]["resourceVersion"].as_str();
        Self::Pod(version.map(str::to_string), news)
    }
}
