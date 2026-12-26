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
use super::settings::{carries_required_tag, format_required_tag, CloudAgentSettings};
use crate::ai_agent::jobs::StopRequest;
use ou_resource_policy::cloud_catalog::{
    get_cloud_integer_flag, get_cloud_resource_kind, with_cloud_article, CloudProvider,
    CloudWritePath, ParsedCloudCommand,
};
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Each call gives up after this long at most (`MAX_CLOUD_CALL_MS`).
pub const MAX_CLOUD_CALL_MS: u64 = 20_000;

/// How often a long-running operation is asked about, and how many times at most
/// (`DEFAULT_CLOUD_POLL_INTERVAL_MS`, `MAX_CLOUD_POLL_INTERVAL_MS`, `MAX_CLOUD_POLLS`).
pub const DEFAULT_CLOUD_POLL_INTERVAL_MS: i64 = 2_000;
pub const MAX_CLOUD_POLL_INTERVAL_MS: i64 = 10_000;
pub const MAX_CLOUD_POLLS: usize = 15;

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
    /// Waits between polls of a long-running operation (tests wait for nothing).
    pub sleep: CloudSleep,
    pub user_agent: String,
    /// Whether OneUptime wants the command stopped: a change it has not sent yet is not sent,
    /// and one that is being carried out is no longer waited for.
    pub(crate) stop: StopRequest,
}

/// A wait the runtime makes: the real one, or a test's that waits for nothing.
pub type CloudSleep =
    Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// The real wait.
pub fn tokio_sleep() -> CloudSleep {
    Arc::new(
        |wait: Duration| -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(tokio::time::sleep(wait))
        },
    )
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
    /// Each call gives up after this long at most: [`MAX_CLOUD_CALL_MS`], less for a posture's
    /// look.
    pub max_call_ms: u64,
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
            max_call_ms: MAX_CLOUD_CALL_MS,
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

    /// One request within what is left of the budget (at most `max_call_ms`). A budget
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
            .clamp(1, self.max_call_ms.max(1));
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

    /// Waits between polls of a long-running operation, never past the budget (`pause`).
    /// `false` when there is no time left to wait, or OneUptime wants the command stopped.
    pub async fn pause(&self, wait_ms: i64) -> bool {
        let wait = wait_ms.min(self.remaining_ms());
        if wait <= 0 {
            return false;
        }
        let waited = (self.runtime.sleep)(Duration::from_millis(u64::try_from(wait).unwrap_or(0)));
        tokio::select! {
            biased;
            () = self.runtime.stop.given() => false,
            () = waited => self.remaining_ms() > 0,
        }
    }

    /// `"ECS service"`, `"virtual machine"` (`kindName`).
    pub fn kind_name(&self) -> &'static str {
        kind_name(
            self.command.provider,
            self.command
                .resource
                .as_ref()
                .and_then(|resource| resource.kind),
        )
    }

    /// The id the command names.
    pub fn resource_id(&self) -> &str {
        self.command
            .resource
            .as_ref()
            .map_or("", |resource| resource.id.as_str())
    }

    /// The id as messages show it: an Azure id lowercased (`shownResourceId`).
    pub fn shown_resource_id(&self) -> String {
        show_cloud_id(self.command.provider, self.resource_id())
    }

    /// A part the resource id carries (cluster, name, zone, ...); "" when it has none (`part`).
    pub fn part(&self, name: &str) -> String {
        self.command
            .resource
            .as_ref()
            .map_or_else(String::new, |resource| resource.part(name).to_string())
    }

    /// THE change call is next: `replaced` is what it replaces (the output's first line). A dry
    /// run stops here, before the call, and the change is never marked started (the first half
    /// of `change`). So does a change that OneUptime no longer wants, as when Enable AI was
    /// turned off while the agent signed in.
    pub fn begin_change(&mut self, replaced: BTreeMap<String, String>) -> Result<(), CloudError> {
        self.replaced = Some(replaced.clone());
        if self.dry_run {
            return Err(CloudError::DryRunStop(replaced));
        }
        if let Some(reason) = self.runtime.stop.reason() {
            return Err(CloudError::NotRun {
                message: format!("The change was not sent, so nothing was changed: {reason}"),
                is_refusal: false,
            });
        }
        self.change_started = true;
        Ok(())
    }

    /// What a failure of THE change call means (the second half of `change`): a connection that
    /// never opened changed nothing; an error answer or no answer did, or may have.
    pub fn change_failed(&self, error: CloudError) -> CloudError {
        match error {
            CloudError::NotRun { .. } => error,
            CloudError::Transport(error) if !error.may_have_been_sent() => CloudError::NotRun {
                message: format!(
                    "The change was not sent, so nothing was changed: {}",
                    error.message
                ),
                is_refusal: false,
            },
            CloudError::Api(error) => CloudError::Change {
                message: error.description,
                answered: true,
                timed_out: false,
            },
            other => {
                let timed_out = matches!(
                    &other,
                    CloudError::Transport(error) if error.kind == CloudTransportFailureKind::Timeout
                );
                CloudError::Change {
                    message: format!(
                        "{} ({other}). It may still have been carried out: read the {}'s state before trying again.",
                        if timed_out {
                            format!("{} did not answer the change in time", self.cloud_name())
                        } else {
                            format!(
                                "The connection to {} failed after the change was sent",
                                self.cloud_name()
                            )
                        },
                        self.kind_name()
                    ),
                    answered: false,
                    timed_out,
                }
            }
        }
    }

    /// The required tag (`ONEUPTIME_AI_CLOUD_REQUIRED_TAG`), on the tags the resource carries -
    /// `None` when this kind cannot carry any (`checkRequiredTag`).
    pub fn check_required_tag(
        &self,
        tags: Option<&BTreeMap<String, String>>,
    ) -> Result<(), CloudError> {
        if let Some(problem) = &self.settings.required_tag_problem {
            return self.refuse(problem.clone());
        }
        let Some(tag) = &self.settings.required_tag else {
            return Ok(());
        };
        let shown = format_required_tag(tag);
        let word = if self.provider() == CloudProvider::Gcp {
            "label"
        } else {
            "tag"
        };
        let Some(tags) = tags else {
            return self.refuse(format!(
                "the agent only changes resources that carry the {word} {shown} (ONEUPTIME_AI_CLOUD_REQUIRED_TAG), and {} cannot carry one, so it does not change {}",
                with_cloud_article(self.kind_name()),
                self.shown_resource_id()
            ));
        };
        if !carries_required_tag(self.provider(), tag, tags) {
            return self.refuse(format!(
                "the agent only changes resources that carry the {word} {shown} (ONEUPTIME_AI_CLOUD_REQUIRED_TAG), and the {} {} does not, so nothing was changed. Add the {word} to the resource to let OneUptime AI change it.",
                self.kind_name(),
                self.shown_resource_id()
            ));
        }
        Ok(())
    }

    /// The `--count` a scale asks for, inside its bounds (`checkCount`): above the current count
    /// and within the maximum for scale-out (refused from zero when the maximum is only the
    /// doubling rule), below it and not under the minimum (never under 1) for scale-in.
    pub fn check_count(&self, bounds: &CountBounds) -> Result<i64, CloudError> {
        let Some(requested) = get_cloud_integer_flag(&self.command, "count").map(i64::from) else {
            return self.refuse("the scale names no --count");
        };
        let current = bounds.current;
        let unit = &bounds.unit;
        let kind = self.kind_name();
        if self.command.operation.name == "scale-out" {
            if current <= 0 && !bounds.maximum_is_platform_limit {
                return self.refuse(format!(
                    "the {kind}'s {unit} is 0, and nothing bounds a scale out from zero (the agent never more than doubles a count the platform sets no maximum for), so nothing was changed: start it at the size it needs by hand"
                ));
            }
            if requested <= current {
                return self.refuse(format!(
                    "--count {requested} is not above the {kind}'s {unit}, {current}: scale-out raises it (scale-in lowers it), so nothing was changed"
                ));
            }
            if requested > bounds.maximum {
                return self.refuse(format!(
                    "--count {requested} is above {}, the most the {kind} may run ({}), so nothing was changed",
                    bounds.maximum, bounds.maximum_source
                ));
            }
            return Ok(requested);
        }
        let minimum = bounds.minimum.max(1);
        if requested >= current {
            return self.refuse(format!(
                "--count {requested} is not below the {kind}'s {unit}, {current}: scale-in lowers it (scale-out raises it), so nothing was changed"
            ));
        }
        if requested < minimum {
            return self.refuse(format!(
                "--count {requested} is below {minimum}, the fewest the {kind} may run ({}), so nothing was changed",
                if bounds.minimum >= 1 {
                    bounds.minimum_source.as_str()
                } else {
                    "never 0"
                }
            ));
        }
        Ok(requested)
    }
}

/// The bounds of a scale (`CountBounds`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountBounds {
    pub current: i64,
    /// Before the floor of 1.
    pub minimum: i64,
    pub minimum_source: String,
    pub maximum: i64,
    pub maximum_source: String,
    /// The maximum is the platform's own (a group's MaxSize), not the doubling rule.
    pub maximum_is_platform_limit: bool,
    /// "desired count", "instance count", "minimum instances".
    pub unit: String,
}

/// Bounds where the platform may set a maximum: its own when it does, else at most double the
/// current count (`boundsOf`).
pub fn bounds_of(
    current: i64,
    unit: &str,
    minimum: Option<i64>,
    minimum_source: Option<&str>,
    maximum: Option<i64>,
    maximum_source: Option<&str>,
) -> CountBounds {
    let platform_maximum = maximum.filter(|maximum| *maximum > 0);
    CountBounds {
        current,
        unit: unit.to_string(),
        minimum: minimum.unwrap_or(1),
        minimum_source: minimum_source.unwrap_or("never 0").to_string(),
        maximum: platform_maximum.unwrap_or_else(|| (current * 2).max(0)),
        maximum_source: match platform_maximum {
            Some(_) => maximum_source.unwrap_or("the platform's maximum").to_string(),
            None => format!(
                "double its {unit} of {current}: no maximum is set, and the agent never more than doubles it"
            ),
        },
        maximum_is_platform_limit: platform_maximum.is_some(),
    }
}

/// "a → b" for the output (`arrow`).
pub fn arrow(from: impl fmt::Display, to: impl fmt::Display) -> String {
    format!("{from} \u{2192} {to}")
}

/// What a change reports once its call was accepted: the lines after the replaced value
/// (`CloudChangeOutcome`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CloudChangeOutcome {
    pub lines: Vec<String>,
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
