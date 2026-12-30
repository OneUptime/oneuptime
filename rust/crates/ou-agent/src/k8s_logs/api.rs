//! What the tailer asks the Kubernetes API.

use super::lines::LogSource;
use super::pods::{parse_pod, K8sPodSummary};
use crate::framework::{agent_http_builder_trusting, AgentError, AgentResult};
use crate::trust::{agent_roots_and, told};
use chrono::{DateTime, SecondsFormat};
use ou_config::EnvSource;
use ou_http_kit::{connecting_within, CertificateCheck};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;
use std::fs;
use std::time::Duration;
use tokio::time::timeout;

/// How long a connection may take to open.
const CONNECT_WITHIN: Duration = Duration::from_secs(10);

/// How long a question with a short answer may take, answer included.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

/// Pods asked for at a time.
const PODS_PER_PAGE: u32 = 250;

/// Idle connections kept for the next question.
const IDLE_CONNECTIONS: usize = 8;

/// How much of an error's text is told.
const TOLD_CHARS: usize = 300;

/// Maximum response body size read for a single Kubernetes API JSON answer (32 MiB).
const MAX_API_ANSWER_BYTES: usize = 32 * 1024 * 1024;

/// Maximum error body size read when formatting a non-2xx API error (64 KiB).
const MAX_API_ERROR_BYTES: usize = 64 * 1024;

/// A question the API did not answer as asked.
#[derive(Debug)]
pub(crate) struct ApiError {
    /// The status it answered with, if it answered.
    pub(crate) status: Option<StatusCode>,
    /// What went wrong, for the person who runs the tailer.
    pub(crate) message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl ApiError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
        }
    }

    fn after(self, doing: &str) -> Self {
        Self {
            message: format!("{doing}: {}", self.message),
            ..self
        }
    }
}

/// From where on a log is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadSince {
    /// That many seconds back, on the node's own clock.
    Seconds(u64),
    /// That moment, in Unix seconds: the API takes no finer time.
    Time(i64),
}

/// One page of the cluster's pods.
#[derive(Debug)]
pub(super) struct PodPage {
    pub(super) pods: Vec<K8sPodSummary>,
    /// What asks for the next page, empty on the last one.
    pub(super) next: String,
    /// The version of the list, from which a watch goes on.
    pub(super) version: String,
}

#[derive(Deserialize)]
struct RawPage {
    #[serde(default)]
    metadata: RawPageMetadata,
    #[serde(default)]
    items: Option<Vec<Box<RawValue>>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawPageMetadata {
    resource_version: Option<String>,
    #[serde(rename = "continue")]
    next: Option<String>,
}

/// The address of the API of the cluster that this pod runs in, if it runs in one.
pub(crate) fn address_in_cluster(env: &EnvSource) -> Option<String> {
    let host = env.get_non_empty("KUBERNETES_SERVICE_HOST")?;
    let port = env.get_non_empty("KUBERNETES_SERVICE_PORT");
    let port = port.as_deref().unwrap_or("443");
    Some(if host.contains(':') && !host.starts_with('[') {
        format!("https://[{host}]:{port}")
    } else {
        format!("https://{host}:{port}")
    })
}

/// The Kubernetes API of the cluster, asked with the pod's ServiceAccount.
#[derive(Debug)]
pub(crate) struct KubernetesApi {
    http: Client,
    base: String,
    token_path: String,
}

impl KubernetesApi {
    /// The API at `base`. Every request carries the ServiceAccount token, so only an API
    /// server whose certificate chains to the cluster CA in the file at `cluster_ca_path`
    /// (or to a public root) is ever sent one.
    pub(crate) fn new(
        base: String,
        cluster_ca_path: &str,
        token_path: String,
    ) -> AgentResult<Self> {
        let cannot_use = |why: String| {
            AgentError::Http(format!(
                "cannot use the cluster CA {cluster_ca_path}: {why}"
            ))
        };
        let cluster_ca = fs::read(cluster_ca_path).unwrap_or_default();
        let roots = agent_roots_and(&cluster_ca).map_err(cannot_use)?;
        let builder = agent_http_builder_trusting(CertificateCheck::of_process(), &roots);
        // No limit for a whole answer: a log that is followed has no end. HTTP/1.1, as an API
        // server lets only about a hundred requests share one HTTP/2 connection, and each
        // followed log is one for as long as its container runs.
        let http = connecting_within(builder, CONNECT_WITHIN)
            .http1_only()
            .pool_max_idle_per_host(IDLE_CONNECTIONS)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|error| cannot_use(told(&error)))?;
        Ok(Self {
            http,
            base,
            token_path,
        })
    }

    /// A request with the ServiceAccount token, which is read each time: the kubelet replaces
    /// the file before the token in it expires.
    pub(crate) fn get(&self, path: &str) -> RequestBuilder {
        let request = self.http.get(format!("{}{path}", self.base));
        let token = fs::read_to_string(&self.token_path).unwrap_or_default();
        match token.trim() {
            "" => request,
            token => request.bearer_auth(token),
        }
    }

    /// One page of all pods; `next` is empty for the first one.
    pub(super) async fn pods(&self, next: &str) -> Result<PodPage, ApiError> {
        let limit = PODS_PER_PAGE.to_string();
        let mut request = self.get("/api/v1/pods").query(&[("limit", limit)]);
        if !next.is_empty() {
            request = request.query(&[("continue", next)]);
        }
        let page = answer_to(request)
            .await
            .map_err(|error| error.after("k8s list pods failed"))?;
        let unreadable = |error| ApiError::new(format!("k8s pods json failed: {error}"));
        let page: RawPage = serde_json::from_slice(&page).map_err(unreadable)?;
        // One pod at a time: a page is many times larger once it is taken apart.
        let mut pods = Vec::new();
        for item in page.items.unwrap_or_default() {
            let pod: Value = serde_json::from_str(item.get()).map_err(unreadable)?;
            pods.extend(parse_pod(&pod));
        }
        Ok(PodPage {
            pods,
            next: page.metadata.next.unwrap_or_default(),
            version: page.metadata.resource_version.unwrap_or_default(),
        })
    }

    /// Opens a watch of all pods from `version` on, for `watch_for`.
    pub(super) async fn watch_pods(
        &self,
        version: &str,
        watch_for: Duration,
    ) -> Result<Response, ApiError> {
        let seconds = watch_for.as_secs().max(1).to_string();
        let request = self
            .get("/api/v1/pods")
            .query(&[
                ("watch", "1"),
                ("allowWatchBookmarks", "true"),
                ("resourceVersion", version),
                ("timeoutSeconds", &seconds),
            ])
            .header("Accept-Encoding", "identity");
        opened(request, ANSWER_WITHIN)
            .await
            .map_err(|error| error.after("k8s watch pods failed"))
    }

    /// The pod of that name, or `None` when there is none.
    pub(super) async fn pod(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<Option<K8sPodSummary>, ApiError> {
        let path = format!("/api/v1/namespaces/{namespace}/pods/{name}");
        match answer_to(self.get(&path)).await {
            Ok(pod) => serde_json::from_slice(&pod)
                .map(|pod: Value| parse_pod(&pod))
                .map_err(|error| ApiError::new(format!("k8s pod json failed: {error}"))),
            Err(error) if error.status == Some(StatusCode::NOT_FOUND) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// A node's `kubernetes.io/os` label (`""` when it has none).
    pub(super) async fn node_os(&self, node: &str) -> Result<String, ApiError> {
        let answer = answer_to(self.get(&format!("/api/v1/nodes/{node}"))).await?;
        let node: Value =
            serde_json::from_slice(&answer).map_err(|error| ApiError::new(error.to_string()))?;
        Ok(node
            .pointer("/metadata/labels/kubernetes.io~1os")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Opens the log of a container: of its newest run, or of the one before with `previous`.
    /// With `follow` it stays open for as long as the container runs.
    pub(super) async fn log(
        &self,
        source: &LogSource,
        previous: bool,
        follow: bool,
        since: ReadSince,
        answer_within: Duration,
    ) -> Result<Response, ApiError> {
        let since = match since {
            ReadSince::Seconds(seconds) => ("sinceSeconds", seconds.to_string()),
            ReadSince::Time(at) => (
                "sinceTime",
                DateTime::from_timestamp(at, 0)
                    .unwrap_or_default()
                    .to_rfc3339_opts(SecondsFormat::Secs, true),
            ),
        };
        let mut query = vec![
            ("container", source.container_name.clone()),
            ("timestamps", "true".to_string()),
            since,
        ];
        if previous {
            query.push(("previous", "true".to_string()));
        }
        if follow {
            query.push(("follow", "true".to_string()));
        }
        let path = format!(
            "/api/v1/namespaces/{}/pods/{}/log",
            source.namespace, source.pod_name
        );
        let request = self
            .get(&path)
            .query(&query)
            .header("Accept-Encoding", "identity");
        opened(request, answer_within).await
    }
}

/// Sends a request and gives the answer as soon as it begins.
async fn opened(request: RequestBuilder, answer_within: Duration) -> Result<Response, ApiError> {
    let response = timeout(answer_within, request.send())
        .await
        .map_err(|_| {
            ApiError::new(format!(
                "no answer from the Kubernetes API within {} s",
                answer_within.as_secs()
            ))
        })?
        .map_err(|error| ApiError::new(told(&error)))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let mut response = response;
    let said_bytes = timeout(
        CONNECT_WITHIN,
        read_bounded_prefix(&mut response, MAX_API_ERROR_BYTES),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();
    let said = String::from_utf8_lossy(&said_bytes).into_owned();
    // Kubernetes says why in the `message` of a Status object.
    let said = serde_json::from_str::<Value>(&said)
        .ok()
        .and_then(|status| Some(status.get("message")?.as_str()?.to_string()))
        .unwrap_or(said);
    let said: String = said.trim().chars().take(TOLD_CHARS).collect();
    Err(ApiError {
        status: Some(status),
        message: format!("HTTP {status}: {said}"),
    })
}

async fn read_bounded_prefix(
    response: &mut Response,
    limit: usize,
) -> Result<Vec<u8>, reqwest::Error> {
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let room = limit.saturating_sub(out.len());
        if room == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// Sends a request and gives its whole answer, bounded to [`MAX_API_ANSWER_BYTES`].
pub(crate) async fn answer_to(request: RequestBuilder) -> Result<Vec<u8>, ApiError> {
    let answer = async {
        let mut response = opened(request, ANSWER_WITHIN).await?;
        if response
            .content_length()
            .is_some_and(|len| len as usize > MAX_API_ANSWER_BYTES)
        {
            return Err(ApiError::new(format!(
                "Kubernetes API response exceeded {MAX_API_ANSWER_BYTES} bytes"
            )));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| ApiError::new(told(&error)))?
        {
            if body.len().saturating_add(chunk.len()) > MAX_API_ANSWER_BYTES {
                return Err(ApiError::new(format!(
                    "Kubernetes API response exceeded {MAX_API_ANSWER_BYTES} bytes"
                )));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    };
    timeout(ANSWER_WITHIN, answer).await.unwrap_or_else(|_| {
        Err(ApiError::new(format!(
            "no whole answer from the Kubernetes API within {} s",
            ANSWER_WITHIN.as_secs()
        )))
    })
}
