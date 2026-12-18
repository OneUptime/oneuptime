//! What every cloud's operations share (Node's `Executors/Cloud/CloudChange.ts`): the
//! per-command run - its time budget, the reads before a change, the ONE change call - and the
//! ways a command fails.
//!
//! A command fails in one of two ways, and the difference is what the server needs to know (did
//! it change anything?):
//! - [`CloudError::NotRun`]: nothing was changed - a refusal (bounds, the tag, the resource's
//!   state), missing credentials, a read before the change that failed. Reported with no exit
//!   code and no output: "never ran".
//! - [`CloudError::Change`]: the change call itself failed after it was sent, or may have been:
//!   an error answer (exit code 1), or no answer in time (it may still have landed). Reported
//!   with output: "ran", so it is never forgotten or repeated blindly.

use super::http::{
    CloudHttpMethod, CloudHttpRequest, CloudHttpResponse, CloudTransport, CloudTransportError,
    CloudTransportFailureKind, MAX_CLOUD_RESPONSE_BYTES,
};
use super::settings::CloudAgentSettings;
use ou_resource_policy::cloud_catalog::{
    get_cloud_resource_kind, CloudProvider, CloudWritePath, ParsedCloudCommand,
};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Each call gives up after this long at most (`MAX_CLOUD_CALL_MS`).
pub const MAX_CLOUD_CALL_MS: u64 = 20_000;

/// The run stops this long before its budget, so the result is reported before the job loop or
/// the server gives up on the command (`CLOUD_RUN_HEADROOM_MS`).
pub const CLOUD_RUN_HEADROOM_MS: u64 = 1_500;

/// A cloud API's error answer, already read and described: the description names the call, what
/// the cloud said and - for a refusal of the agent's identity - the permission it lacks
/// (`CloudApiError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudApiError {
    pub status: u16,
    pub code: Option<String>,
    pub description: String,
    pub is_access_denied: bool,
}

/// Why a cloud command did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudError {
    /// A failure with its message (Node's plain `Error`).
    Failed(String),
    /// A call that got no answer.
    Transport(CloudTransportError),
    /// An error answer.
    Api(CloudApiError),
    /// Nothing was changed (`CloudNotRunError`); a refusal is the agent's own decision.
    NotRun { message: String, is_refusal: bool },
    /// A dry run reached the change's call and stopped there (`CloudDryRunStop`).
    DryRunStop(BTreeMap<String, String>),
    /// The change call failed after it was (or may have been) sent (`CloudChangeError`).
    Change {
        message: String,
        answered: bool,
        timed_out: bool,
    },
}

impl fmt::Display for CloudError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloudError::Failed(message) => formatter.write_str(message),
            CloudError::Transport(error) => formatter.write_str(&error.message),
            CloudError::Api(error) => formatter.write_str(&error.description),
            CloudError::NotRun { message, .. } => formatter.write_str(message),
            CloudError::DryRunStop(_) => formatter
                .write_str("The dry run stopped before the change's call, so nothing was sent."),
            CloudError::Change { message, .. } => formatter.write_str(message),
        }
    }
}

impl From<CloudTransportError> for CloudError {
    fn from(error: CloudTransportError) -> Self {
        CloudError::Transport(error)
    }
}

impl From<CloudApiError> for CloudError {
    fn from(error: CloudApiError) -> Self {
        CloudError::Api(error)
    }
}

/// The clock and transport every call goes through (`CloudRuntime`; tests fake both).
#[derive(Clone)]
pub struct CloudRuntime {
    pub transport: CloudTransport,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub user_agent: String,
}

impl fmt::Debug for CloudRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CloudRuntime")
            .field("user_agent", &self.user_agent)
            .finish_non_exhaustive()
    }
}

/// Milliseconds since the epoch, now.
pub fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

impl CloudRuntime {
    pub fn now_ms(&self) -> i64 {
        (self.now_ms)()
    }
}

/// One request as a run sends it: everything but its budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudSend {
    pub method: CloudHttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// `"ECS service"`, `"virtual machine"` (`kindName`).
pub fn kind_name(provider: CloudProvider, kind: Option<&str>) -> &'static str {
    get_cloud_resource_kind(provider, kind).map_or("resource", |known| known.display_name)
}

/// A resource id as output shows it (`showCloudId`): an Azure id lowercased, so the output's
/// redactor leaves it readable.
pub fn show_cloud_id(provider: CloudProvider, id: &str) -> String {
    if provider == CloudProvider::Azure {
        id.to_lowercase()
    } else {
        id.to_string()
    }
}

/// One command being run: its budget, its reads and its one change (`CloudCommandRun`).
#[derive(Debug)]
pub struct CloudCommandRun {
    pub runtime: CloudRuntime,
    pub command: ParsedCloudCommand,
    pub settings: CloudAgentSettings,
    pub timeout_in_ms: u64,
    /// The value the change replaces, set right before the change call.
    pub replaced: Option<BTreeMap<String, String>>,
    /// Whether a change can run as the agent is set up, as `cloud whoami` found its write role,
    /// identity or account.
    pub write_path: Option<CloudWritePath>,
    pub change_started: bool,
    pub deadline_ms: i64,
    pub dry_run: bool,
}

impl CloudCommandRun {
    pub fn new(
        runtime: CloudRuntime,
        command: ParsedCloudCommand,
        settings: CloudAgentSettings,
        timeout_in_ms: u64,
        dry_run: bool,
    ) -> Self {
        let started = runtime.now_ms();
        let budget = i64::try_from(timeout_in_ms).unwrap_or(i64::MAX);
        Self {
            runtime,
            command,
            settings,
            timeout_in_ms,
            replaced: None,
            write_path: None,
            change_started: false,
            deadline_ms: started
                .saturating_add(budget)
                .saturating_sub(CLOUD_RUN_HEADROOM_MS as i64),
            dry_run,
        }
    }

    pub fn provider(&self) -> CloudProvider {
        self.command.provider
    }

    pub fn cloud_name(&self) -> &'static str {
        self.command.provider.name()
    }

    pub fn remaining_ms(&self) -> i64 {
        self.deadline_ms - self.runtime.now_ms()
    }

    /// Nothing changed: say why (`refuse`).
    pub fn refuse<T>(&self, reason: impl Into<String>) -> Result<T, CloudError> {
        Err(CloudError::NotRun {
            message: reason.into(),
            is_refusal: true,
        })
    }

    /// One request within what is left of the budget (at most [`MAX_CLOUD_CALL_MS`]). A budget
    /// already spent refuses before sending (`send`).
    pub async fn send(&self, request: CloudSend) -> Result<CloudHttpResponse, CloudTransportError> {
        let remaining = self.remaining_ms();
        if remaining <= 0 {
            return Err(CloudTransportError::new(
                CloudTransportFailureKind::Connect,
                format!(
                    "the command's time budget ({}ms) ran out before the call",
                    self.timeout_in_ms
                ),
            ));
        }
        let budget = u64::try_from(remaining)
            .unwrap_or(1)
            .clamp(1, MAX_CLOUD_CALL_MS);
        (self.runtime.transport)(CloudHttpRequest {
            method: request.method,
            url: request.url,
            headers: request.headers,
            body: request.body,
            timeout: Duration::from_millis(budget),
            max_response_bytes: MAX_CLOUD_RESPONSE_BYTES,
        })
        .await
    }

    /// A read before the change. Any failure means nothing was changed, so it becomes a
    /// [`CloudError::NotRun`]; `what` says what the read was for (`read`).
    pub fn read_failed(&self, what: &str, error: CloudError) -> CloudError {
        match error {
            CloudError::NotRun { .. } => error,
            other => CloudError::NotRun {
                message: format!(
                    "The agent could not ask {} {what}, so nothing was changed: {other}",
                    self.cloud_name()
                ),
                is_refusal: false,
            },
        }
    }
}

/// A sender for posture and start-up calls, each with its own short budget (`probeSender`).
pub async fn send_within(
    transport: &CloudTransport,
    request: CloudSend,
    timeout: Duration,
) -> Result<CloudHttpResponse, CloudTransportError> {
    transport(CloudHttpRequest {
        method: request.method,
        url: request.url,
        headers: request.headers,
        body: request.body,
        timeout,
        max_response_bytes: MAX_CLOUD_RESPONSE_BYTES,
    })
    .await
}
