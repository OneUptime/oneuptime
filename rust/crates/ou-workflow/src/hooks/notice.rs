//! How the workflow service hears that a workflow changed (Node's
//! `WorkflowService.notifyWorkflowService`): a `POST` of `{}` to `/workflow/update/<id>` on the
//! app (`WorkflowHostname`), presenting the installation's cluster key, so a schedule moves to
//! what the workflow now says.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ou_http_kit::ClusterKeyError;
use serde_json::json;
use tokio::sync::OnceCell;

/// The longest a notice may take before it is given up as not sent.
const NOTICE_TIMEOUT: Duration = Duration::from_secs(30);

/// Reads the installation's cluster key, which a notice presents
/// (`ClusterKeyAuthorization.getInstallationClusterKey`): `Err` with why it could not be read.
pub type ClusterKeySource =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync>;

/// The notices the hooks send the workflow service.
pub struct WorkflowServiceNotice {
    /// The app the workflow service runs in, as `http://<host>:<port>` (`WorkflowHostname`).
    app: String,
    /// The installation's cluster key, once read.
    cluster_key: OnceCell<String>,
    /// Where it is read from, the first time a notice is sent.
    key_source: ClusterKeySource,
}

impl fmt::Debug for WorkflowServiceNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkflowServiceNotice")
            .field("app", &self.app)
            .finish_non_exhaustive()
    }
}

impl WorkflowServiceNotice {
    /// Notices sent to the workflow service in `app` (`http://<host>:<port>`), presenting the
    /// cluster key `key_source` reads the first time one is sent.
    pub fn new(app: impl Into<String>, key_source: ClusterKeySource) -> Self {
        Self {
            app: app.into(),
            cluster_key: OnceCell::new(),
            key_source,
        }
    }

    /// Tells the workflow service that the workflow `workflow_id` changed. `Err` says why the
    /// notice could not be sent, as Node's `API.post` throws an `APIException`; an answer that
    /// refuses it is no error, as `API.post` hands such an answer back rather than throwing.
    pub async fn workflow_changed(&self, workflow_id: &str) -> Result<(), String> {
        let url = format!("{}/workflow/update/{workflow_id}", self.app);
        let cluster_key = self
            .cluster_key
            .get_or_try_init(|| (self.key_source)())
            .await
            .map_err(|reason| format!("Request failed to {url}. {reason}"))?;
        let sent = ou_http_kit::post_internal_with_cluster_key(
            &url,
            Some(cluster_key),
            &json!({}),
            NOTICE_TIMEOUT,
        )
        .await;
        match sent {
            Ok(()) | Err(ClusterKeyError::UpstreamStatus(_)) => Ok(()),
            Err(error) => Err(format!("Request failed to {url}. {error}")),
        }
    }
}
