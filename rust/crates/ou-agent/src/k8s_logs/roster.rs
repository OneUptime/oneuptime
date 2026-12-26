//! Which containers' logs are read: one reader for each container of each pod in scope.

use super::cluster::PodNews;
use super::lines::LogSource;
use super::pods::K8sPodSummary;
use super::tail::{ContainerView, Over, Since, Tail, Tools};
use super::{
    derive_service_name, is_pod_logs_opted_out, matches_agent_selector, stopping, NamespaceFilter,
    NodeOsFilter, NodeOsVerdict, NODE_OS_READ_FAILED,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{sleep, Instant};
use tracing::{error, warn};

/// A pod whose logs are read.
#[derive(Debug)]
struct TailedPod {
    /// From when on its logs are read.
    since: Since,
    /// What the readers of its containers are told.
    containers: HashMap<String, watch::Sender<ContainerView>>,
}

/// Keeps a reader for each container in scope.
#[derive(Debug)]
pub(super) struct Roster {
    tools: Arc<Tools>,
    stop: watch::Receiver<bool>,
    namespaces: NamespaceFilter,
    nodes: NodeOsFilter,
    since: Since,
    /// Pods whose logs are read, by UID.
    tailed: HashMap<String, TailedPod>,
    /// UIDs of the pods whose logs are not read.
    left_out: HashSet<String>,
    /// Pods that wait until the OS of their node is known, by node and UID.
    parked: HashMap<String, HashMap<String, K8sPodSummary>>,
    /// Lookups of a node's OS under way, one for each node with parked pods.
    lookups: JoinSet<(String, Result<String, String>)>,
    readers: JoinSet<()>,
    /// When the next log may be opened: the first ones are not all opened at once.
    next_open: Instant,
}

impl Roster {
    pub(super) fn new(tools: Arc<Tools>, stop: watch::Receiver<bool>) -> Self {
        let cfg = &tools.cfg;
        Self {
            stop,
            namespaces: NamespaceFilter::new(&cfg.namespace_include, &cfg.namespace_exclude),
            nodes: NodeOsFilter::new(&cfg.node_os_include),
            since: Since::before_now(Duration::from_secs(cfg.since_seconds_on_start)),
            tailed: HashMap::new(),
            left_out: HashSet::new(),
            parked: HashMap::new(),
            lookups: JoinSet::new(),
            readers: JoinSet::new(),
            next_open: Instant::now(),
            tools,
        }
    }

    /// Follows the news until the tailer stops, then waits until every reader has handed over
    /// what it still held.
    pub(super) async fn run(mut self, mut news: mpsc::Receiver<PodNews>) {
        loop {
            tokio::select! {
                () = stopping(&mut self.stop) => break,
                heard = news.recv() => match heard {
                    Some(PodNews::Is(pod)) => self.pod_is(*pod),
                    Some(PodNews::Gone(uid)) => self.pod_is_gone(&uid),
                    Some(PodNews::All(uids)) => self.only_these_are_left(&uids),
                    None => return,
                },
                Some(found) = self.lookups.join_next() => {
                    if let Ok((node, os)) = found {
                        self.node_os_is(node, os);
                    }
                }
                Some(ended) = self.readers.join_next() => {
                    if let Err(error) = ended {
                        error!(%error, "the reader of a container's log ended by itself");
                    }
                }
            }
        }
        while self.readers.join_next().await.is_some() {}
    }

    fn pod_is(&mut self, pod: K8sPodSummary) {
        let cfg = &self.tools.cfg;
        let is_wanted = cfg.share.has(&pod.pod_uid)
            && self.namespaces.is_allowed(&pod.namespace)
            && !matches_agent_selector(&pod, &cfg.agent_namespace, &cfg.agent_label_selector)
            && !is_pod_logs_opted_out(&pod);
        if !is_wanted {
            self.leave(&pod.pod_uid, Over::Unwanted);
            self.left_out.insert(pod.pod_uid);
            return;
        }
        match self.nodes.lookup(&pod.node_name) {
            NodeOsVerdict::Allowed => self.read(&pod),
            NodeOsVerdict::Denied => {}
            // A pod that no node has taken yet: news follow once one has.
            NodeOsVerdict::Unknown if pod.node_name.is_empty() => {}
            NodeOsVerdict::Unknown => {
                let node = pod.node_name.clone();
                if !self.parked.contains_key(&node) {
                    self.ask_node_os(node.clone(), Duration::ZERO);
                }
                let parked = self.parked.entry(node).or_default();
                parked.insert(pod.pod_uid.clone(), pod);
            }
        }
    }

    fn pod_is_gone(&mut self, uid: &str) {
        self.leave(uid, Over::Gone);
        self.left_out.remove(uid);
    }

    fn only_these_are_left(&mut self, uids: &HashSet<String>) {
        let gone: Vec<String> = self
            .tailed
            .keys()
            .chain(&self.left_out)
            .chain(self.parked.values().flat_map(HashMap::keys))
            .filter(|uid| !uids.contains(*uid))
            .cloned()
            .collect();
        for uid in gone {
            self.pod_is_gone(&uid);
        }
    }

    /// Tells the readers of a pod why its logs are read no further.
    fn leave(&mut self, uid: &str, over: Over) {
        for pods in self.parked.values_mut() {
            pods.remove(uid);
        }
        let Some(pod) = self.tailed.remove(uid) else {
            return;
        };
        for view in pod.containers.into_values() {
            view.send_modify(|view| view.over = Some(over));
        }
    }

    fn ask_node_os(&mut self, node: String, after: Duration) {
        let api = self.tools.api.clone();
        self.lookups.spawn(async move {
            sleep(after).await;
            let os = api.node_os(&node).await.map_err(|error| error.message);
            (node, os)
        });
    }

    fn node_os_is(&mut self, node: String, os: Result<String, String>) {
        let waiting = self.parked.remove(&node).unwrap_or_default();
        match os {
            Ok(os) => {
                self.nodes.record_node_os(node, &os);
                for pod in waiting.into_values() {
                    self.pod_is(pod);
                }
            }
            // No verdict: asked again after a while, as long as a pod waits for it.
            Err(error) => {
                let message = NODE_OS_READ_FAILED;
                warn!(message, node, error);
                if !waiting.is_empty() {
                    self.parked.insert(node.clone(), waiting);
                    self.ask_node_os(node, self.tools.pace.node_os_retry);
                }
            }
        }
    }

    /// Tells the readers of a pod's containers how it stands with them, and starts one for
    /// each container that has none.
    fn read(&mut self, pod: &K8sPodSummary) {
        // The logs of a pod that was left out until now are read from this moment on.
        let since = if self.left_out.remove(&pod.pod_uid) {
            Since::before_now(Duration::ZERO)
        } else {
            self.since
        };
        let service_name = derive_service_name(pod);
        let tailed = self
            .tailed
            .entry(pod.pod_uid.clone())
            .or_insert_with(|| TailedPod {
                since,
                containers: HashMap::new(),
            });
        for container in &pod.containers {
            let source = LogSource {
                namespace: pod.namespace.clone(),
                pod_name: pod.pod_name.clone(),
                pod_uid: pod.pod_uid.clone(),
                container_name: container.name.clone(),
                node_name: pod.node_name.clone(),
                service_name: service_name.clone(),
                labels: pod.labels.clone(),
            };
            if let Some(view) = tailed.containers.get(&container.name) {
                view.send_if_modified(|view| {
                    let is_same = view.runs == container.runs && *view.source == source;
                    if !is_same {
                        view.runs = container.runs.clone();
                        view.source = Arc::new(source);
                    }
                    !is_same
                });
                continue;
            }
            let is_long_over = container
                .runs
                .newest
                .as_ref()
                .is_some_and(|run| run.ended && !tailed.since.reaches(run));
            if is_long_over {
                continue;
            }
            let (view, seen) = watch::channel(ContainerView {
                source: Arc::new(source),
                runs: container.runs.clone(),
                over: None,
            });
            tailed.containers.insert(container.name.clone(), view);
            let open_at = self.next_open.max(Instant::now());
            self.next_open = open_at + self.tools.pace.open_every;
            let reader = Tail::new(self.tools.clone(), tailed.since, seen, self.stop.clone());
            self.readers.spawn(reader.run(open_at));
        }
    }
}
