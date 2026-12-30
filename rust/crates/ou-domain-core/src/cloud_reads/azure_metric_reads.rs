//! How an Azure read asks Azure Monitor for metrics (Node's `AzureMetricReads.ts`, #10291,
//! #14927).
//!
//! A read hands this the metrics each resource is read with, per read group (a grain's window,
//! [`super::azure_metrics::ReadGroup`]), and gets back each resource's series and what Azure
//! Monitor would not answer. Four things decide the calls:
//!
//! 1. Aggregations. Azure Monitor reads every aggregation a call names for every metric in it,
//!    and answers a metric that is not served with one of them with an error of its own. So a
//!    call only holds metrics that are each served with every aggregation the call names
//!    ([`partition_calls`]); one whose supported aggregations are unknown is asked with its own
//!    alone.
//! 2. Batches. Microsoft recommends `metrics:getBatch` over a call per resource for a heavy
//!    reader: up to [`AZURE_METRICS_BATCH_MAX_RESOURCES`] resources of one subscription, Region
//!    and type in one request, on Azure Monitor's regional data plane instead of Resource
//!    Manager's limits. Resources read with the same metrics in the same window share batches; a
//!    resource alone, a split read, a global resource and Azure Government are asked a resource
//!    at a time - but for a key metric the catalog splits alone, whose batch's filter asks every
//!    resource of the type alike (`batches_split`). A batch Azure refuses is asked a resource at
//!    a time instead, and the caller stops asking for such batches for a day (`batch_refusals`).
//! 3. How many at once. [`AZURE_METRIC_CONCURRENCY`] calls at once in all, and
//!    [`AZURE_METRIC_CALLS_PER_PLACE`] per subscription and Region - half as many there each time
//!    Azure says it is busy ("ServerBusy: Too many queries are in flight"), for the rest of the
//!    read.
//! 4. Asking again. A call Azure throttles (429, 529, 503, ServerBusy) is asked again after an
//!    exponential wait with jitter, or as long as its Retry-After or
//!    `x-ms-ratelimit-*-retry-after` header asks when that is longer, [`AZURE_METRIC_CALL_TRIES`]
//!    times in all, while the read has the time. A metric Azure answers as busy inside an answer
//!    is asked again in a later round ([`AZURE_METRIC_ROUNDS`]), alone with the others that were.
//!    A metric Azure says it does not serve is not: the caller remembers it
//!    ([`NotReadKind::Unsupported`]) - unless it was asked with other aggregations than its own,
//!    when it is asked again with its own alone first.
//! 5. A resource Azure Monitor cannot resolve (#12990): "The request includes a resource that
//!    could not be resolved ... Resource: <its id>", each metric's own error in a batch's answer,
//!    or "Failed to find resource mapping" refusing a whole call. Asking again does not change
//!    that, so its metrics are not served and the read says it could not be resolved
//!    (`is_unresolved`). One resource never costs the others of its batch their metrics: one the
//!    error does not name is asked again on its own, and a batch refused for one it names is no
//!    refusal of the type's batches.
//!
//! Each call is a request of the read's budget; a spent budget stops the calls not made yet
//! (`is_cut_short`).

use super::azure_catalog::max_metrics_per_resource;
use super::azure_metrics::{call_aggregations, CallGroup, MetricSeries, SelectedMetric};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_savings::cloud::{CloudError, FailureKind};
use futures::stream::{self, StreamExt};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::time::Duration;

/// Calls at once in all (`AZURE_METRIC_CONCURRENCY`).
pub const AZURE_METRIC_CONCURRENCY: usize = 8;
/// Calls at once per subscription and Region (`AZURE_METRIC_CALLS_PER_PLACE`).
pub const AZURE_METRIC_CALLS_PER_PLACE: usize = 4;
/// Tries of one call Azure throttles, the first included (`AZURE_METRIC_CALL_TRIES`).
pub const AZURE_METRIC_CALL_TRIES: u32 = 4;
/// Rounds of a read: the first, and the ones that ask again for what was busy
/// (`AZURE_METRIC_ROUNDS`).
pub const AZURE_METRIC_ROUNDS: usize = 3;
/// The first wait before a throttled call is asked again (`AZURE_METRIC_FIRST_RETRY_WAIT_MS`).
pub const AZURE_METRIC_FIRST_RETRY_WAIT_MS: i64 = 2_000;
/// The longest of those waits (`AZURE_METRIC_MAX_RETRY_WAIT_MS`).
pub const AZURE_METRIC_MAX_RETRY_WAIT_MS: i64 = 30_000;
/// At most this much more than a Retry-After asked for, at random (`AZURE_METRIC_RETRY_JITTER_MS`).
pub const AZURE_METRIC_RETRY_JITTER_MS: i64 = 1_000;
/// A wait leaves the read this much of its time at least, or is not waited
/// (`AZURE_METRIC_RETRY_MARGIN_MS`).
pub const AZURE_METRIC_RETRY_MARGIN_MS: i64 = 10_000;
/// The most resources of one batch (`AZURE_METRICS_BATCH_MAX_RESOURCES`).
pub const AZURE_METRICS_BATCH_MAX_RESOURCES: usize = 50;

/// Why a read did not get a metric of a resource (`CloudMetricNotReadKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotReadKind {
    /// The cloud does not serve it for the resource: not asked for again until a day has passed.
    Unsupported,
    /// The cloud was too busy to answer, after the read asked again: the next read asks again.
    Throttled,
    /// Anything else: the next read asks again.
    Failed,
}

impl NotReadKind {
    /// Its word, as the connection's state keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Throttled => "throttled",
            Self::Failed => "failed",
        }
    }

    /// Its word read back; `None` for any other.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "unsupported" => Some(Self::Unsupported),
            "throttled" => Some(Self::Throttled),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// The resource a read asks about (`AzureMetricPlace`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricPlace {
    /// Its ARM id.
    pub arm_id: String,
    /// Its subscription.
    pub subscription_id: String,
    /// Its Region, as Resource Manager lists it: "southcentralus".
    pub region: String,
    /// Its type, which is the namespace of its metrics.
    pub resource_type: String,
}

/// What a read asks of one resource (`AzureMetricRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricRequest {
    /// The resource.
    pub place: MetricPlace,
    /// Its metrics, by read group and split.
    pub groups: Vec<CallGroup>,
}

/// A metric of a call that Azure Monitor could not read, while it read the others
/// (`AzureMetricFailure`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricFailure {
    /// The metric's name ("" for a whole call's failure).
    pub metric_name: String,
    /// Azure's code for it, or the call's status.
    pub code: String,
    /// Azure's words.
    pub message: String,
}

/// What one metrics call answered for a resource (`AzureMetricsAnswer`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetricsAnswer {
    /// Its series.
    pub series: Vec<MetricSeries>,
    /// The metrics Azure answered with an error of their own.
    pub failures: Vec<MetricFailure>,
    /// The metrics of a split read that came back with as many series as it asked for at most:
    /// the resource has more values of the dimension than were read.
    pub capped: Vec<String>,
}

/// Why a metrics call was not answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallFailure {
    /// The read's budget is spent: the call was not made (`CloudReadBudgetSpent`).
    BudgetSpent,
    /// Azure did not answer it: its error, and how long its answer's headers asked to wait.
    Failed {
        /// The error.
        error: CloudError,
        /// The wait a Retry-After or `x-ms-ratelimit-*-retry-after` header asked for.
        retry_after_ms: Option<i64>,
    },
}

/// A metric of a resource the read did not get, and why (`AzureMetricNotRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRead {
    /// The metric.
    pub metric: SelectedMetric,
    /// Why.
    pub kind: NotReadKind,
    /// Azure's code, or the call's status.
    pub code: String,
    /// Azure's words.
    pub message: String,
    /// Azure Monitor could not resolve the resource at all: not served, as every metric of it it
    /// was asked for.
    pub is_unresolved: bool,
}

/// What a read got of one resource (`AzureMetricResourceRead`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceRead {
    /// The resource.
    pub place: MetricPlace,
    /// Its series, each with the grain it was asked at.
    pub series: Vec<(MetricSeries, String)>,
    /// The metrics Azure Monitor answered without an error, with points or without.
    pub read: Vec<SelectedMetric>,
    /// The metrics it did not.
    pub not_read: Vec<NotRead>,
    /// The metrics of a split that came back with as many series as were asked for.
    pub capped: Vec<String>,
    /// Calls of it Azure answered: none, and `failure` says why.
    pub answered_calls: usize,
    /// The first failure of a call of it.
    pub failure: Option<CloudError>,
    /// Azure refused a call for naming a metric the resource does not publish
    /// ([`is_unsupported_metrics_refusal`]): read it with its own definitions.
    pub refusal: Option<CloudError>,
    /// The read reached its limit before some of its calls.
    pub is_cut_short: bool,
}

impl ResourceRead {
    /// Nothing read yet of the resource.
    pub fn of(place: MetricPlace) -> Self {
        Self {
            place,
            series: Vec::new(),
            read: Vec::new(),
            not_read: Vec::new(),
            capped: Vec::new(),
            answered_calls: 0,
            failure: None,
            refusal: None,
            is_cut_short: false,
        }
    }
}

/// A batch Azure refused: its resources were read a resource at a time
/// (`AzureMetricBatchRefusal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRefusal {
    /// The batch's first resource: its subscription, Region and type are the batch's.
    pub place: MetricPlace,
    /// Azure's refusal.
    pub error: CloudError,
}

/// What a read got (`AzureMetricReadResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReadResult {
    /// Each request's, in the requests' order.
    pub reads: Vec<ResourceRead>,
    /// The read groups a call of was answered: their windows move on.
    pub groups_read: HashSet<String>,
    /// The batches Azure refused.
    pub batch_refusals: Vec<BatchRefusal>,
    /// The batch API's sign-in failed: every batch was read a resource at a time.
    pub batch_sign_in_failure: Option<CloudError>,
    /// Calls made.
    pub calls: usize,
    /// How many of them were batches.
    pub batch_calls: usize,
}

/// Azure Monitor's API as the read asks it (Node's `AzureArm` metric calls): each call asked
/// once, its caller asking again.
#[async_trait::async_trait]
pub trait MetricsApi: Send + Sync {
    /// Whether a Region's metrics may be read in batches (`canBatchMetrics`).
    fn can_batch_metrics(&self, region: &str) -> bool;

    /// Signs in to Azure Monitor's data plane, which batches are read from
    /// (`getDataPlaneToken`).
    async fn sign_in_for_batches(&self) -> Result<(), CloudError>;

    /// Some metrics of one resource (`getMetrics`).
    async fn get_metrics(
        &self,
        resource_id: &str,
        group: &CallGroup,
        metrics: &[SelectedMetric],
    ) -> Result<MetricsAnswer, CallFailure>;

    /// The same metrics of up to [`AZURE_METRICS_BATCH_MAX_RESOURCES`] resources of one
    /// subscription, Region and type (`getMetricsBatch`): each resource's answer, by its
    /// lowercased id.
    async fn get_metrics_batch(
        &self,
        place: &MetricPlace,
        resource_ids: &[String],
        group: &CallGroup,
        metrics: &[SelectedMetric],
    ) -> Result<HashMap<String, MetricsAnswer>, CallFailure>;

    /// Waits before a call is asked again.
    async fn sleep(&self, wait_ms: i64) {
        tokio::time::sleep(Duration::from_millis(u64::try_from(wait_ms).unwrap_or(0)))
            .outside()
            .await;
    }

    /// What jitter is drawn from: a number from 0 to 1.
    fn random(&self) -> f64 {
        rand::random::<f64>()
    }
}

/// Whether a word stands alone in `text` (lowercased): not inside a longer word.
fn has_word(text: &str, word: &str) -> bool {
    let is_word_byte =
        |byte: Option<&u8>| byte.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(at) = text.get(from..).and_then(|rest| rest.find(word)) {
        let start = from + at;
        let end = start + word.len();
        let before = start.checked_sub(1).and_then(|before| bytes.get(before));
        if !is_word_byte(before) && !is_word_byte(bytes.get(end)) {
            return true;
        }
        from = end;
    }
    false
}

fn contains_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

/// Azure Monitor's words for being too busy to answer: a call's 529 or 429, and a metric's own
/// errorCode in an answer ("Throttled", "Query was throttled with reason: ServerBusy ...
/// QueryThrottledException: Too many queries are in flight"). A whole word: Cosmos DB's metric
/// ThrottledRequestPercentage, named in a refusal's list of valid metrics, is none of them
/// (`THROTTLE_PATTERN`).
fn is_throttle_text(text: &str) -> bool {
    let text = text.to_lowercase();
    has_word(&text, "throttled")
        || contains_any(
            &text,
            &[
                "querythrottledexception",
                "serverbusy",
                "server busy",
                "too many requests",
                "too many queries",
                "toomanyrequests",
                "queries are in flight",
            ],
        )
}

/// A metric's error that the next try may not get: a timeout, a server's (`TRANSIENT_PATTERN`).
fn is_transient_text(text: &str) -> bool {
    contains_any(
        &text.to_lowercase(),
        &[
            "timeout",
            "timed out",
            "serviceunavailable",
            "service unavailable",
            "internalservererror",
            "internal server error",
        ],
    )
}

/// A metric's error that says Azure Monitor does not serve it so: an aggregation it does not
/// have ("Sampling type is not found"), a query it cannot answer ("Bad request")
/// (`UNSUPPORTED_PATTERN`).
fn is_unsupported_text(text: &str) -> bool {
    contains_any(
        &text.to_lowercase(),
        &[
            "sampling type",
            "badrequest",
            "bad request",
            "not supported",
            "does not support",
            "invalid aggregation",
            "failed to find metric configuration",
            "metricnotfound",
            "metric not found",
        ],
    )
}

/// What kind of failure a metric's own error in an answer is (`classifyAzureMetricFailure`).
pub fn classify_failure(code: &str, message: &str) -> NotReadKind {
    let text = format!("{code} {message}");
    if is_throttle_text(&text) {
        NotReadKind::Throttled
    } else if is_unsupported_text(&text) {
        NotReadKind::Unsupported
    } else {
        NotReadKind::Failed
    }
}

/// Azure Monitor refuses a whole metrics call that names a metric the resource does not publish,
/// with a 400 ("Failed to find metric configuration for provider: Microsoft.Sql, resource Type:
/// servers/databases, metric: dtu_consumption_percent, Valid metrics: ..."), rather than
/// answering the others: a vCore database has no DTUs, a Basic load balancer no metrics at all.
/// Such a resource is read with its own definitions instead (`isAzureUnsupportedMetricsRefusal`).
pub fn is_unsupported_metrics_refusal(error: &CloudError) -> bool {
    if error.status != Some(400) {
        return false;
    }
    let text = format!("{} {}", error.body, error.message).to_lowercase();
    text.contains("failed to find metric configuration") || text.contains("valid metrics:")
}

/// Azure Monitor's words for a resource it cannot find the metrics of (#12990): a metric's own
/// error in a batch's answer, "The request includes a resource that could not be resolved, so no
/// metrics could be returned ... Resource: <its id>." - or a whole call's, "Failed to find
/// resource mapping for provider: <provider>, id: <its id>" (`isAzureUnresolvedResourceFailure`).
pub fn is_unresolved_resource_failure(code: &str, message: &str) -> bool {
    contains_any(
        &format!("{code} {message}").to_lowercase(),
        &["could not be resolved", "failed to find resource mapping"],
    )
}

/// The length of the ARM id `text` starts with, if it starts with one:
/// `/subscriptions/<id>/resourcegroups/<group>/providers/<the rest>`, up to the space, quote,
/// comma or bracket after it (`NAMED_RESOURCE_ID`, of lowercased text).
fn resource_id_length(text: &str) -> Option<usize> {
    let segment = |rest: &str| {
        rest.find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(rest.len())
    };
    let rest = text.strip_prefix("/subscriptions/")?;
    let subscription = segment(rest);
    let rest = rest.get(subscription..)?.strip_prefix("/resourcegroups/")?;
    let group = segment(rest);
    let rest = rest.get(group..)?.strip_prefix("/providers/")?;
    let tail = rest
        .find(|c: char| c.is_whitespace() || ",;'\"()<>[]{}".contains(c))
        .unwrap_or(rest.len());
    (subscription > 0 && group > 0 && tail > 0).then(|| text.len() - rest.len() + tail)
}

/// The resources an error names, as their lowercased ARM ids (`getAzureResourceIdsNamed`). A
/// name has dots ("pe-1.nic.6f1c"), but never ends in one, so a sentence's full stop after it is
/// not its.
pub fn resource_ids_named(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let mut ids: Vec<String> = Vec::new();
    let mut from = 0;
    while let Some(at) = text
        .get(from..)
        .and_then(|rest| rest.find("/subscriptions/"))
    {
        let start = from + at;
        match text.get(start..).and_then(resource_id_length) {
            Some(length) => {
                let id = text
                    .get(start..start + length)
                    .unwrap_or("")
                    .trim_end_matches(['.', '/'])
                    .to_string();
                if !id.is_empty() && !ids.contains(&id) {
                    ids.push(id);
                }
                from = start + length;
            }
            None => from = start + 1,
        }
    }
    ids
}

/// A whole call's failure, as a metric's own: its status, and Azure's words (`getCallFailure`).
fn call_failure(error: &CloudError) -> MetricFailure {
    MetricFailure {
        metric_name: String::new(),
        code: error
            .status
            .map(|status| status.to_string())
            .unwrap_or_default(),
        message: error.message.clone(),
    }
}

/// All a call's failure says: its message, and the answer's body it came from
/// (`getCallFailureText`).
fn call_failure_text(error: &CloudError) -> String {
    format!("{} {}", error.body, error.message)
}

/// Whether a metric's own error is worth asking again in this read
/// (`isRetryableMetricFailure`).
fn is_retryable_metric_failure(failure: &MetricFailure) -> bool {
    classify_failure(&failure.code, &failure.message) == NotReadKind::Throttled
        || is_transient_text(&format!("{} {}", failure.code, failure.message))
}

/// Whether a call's failure is Azure being too busy (or a gateway that did not get through):
/// 429, 502, 503, 504, Azure Monitor's 529, or its words for it. Asked again after a wait
/// (`isAzureMetricThrottle`).
pub fn is_metric_throttle(error: &CloudError) -> bool {
    error.kind == FailureKind::RateLimited
        || matches!(error.status, Some(429 | 502 | 503 | 504 | 529))
        || is_throttle_text(&format!("{} {}", error.body, error.message))
}

/// The wait before try `attempt + 1` (`getAzureMetricRetryWaitMs`):
/// [`AZURE_METRIC_FIRST_RETRY_WAIT_MS`], doubling each try up to
/// [`AZURE_METRIC_MAX_RETRY_WAIT_MS`], of which half is drawn at random - so the calls a
/// throttle stopped together do not all come back together - or what Azure asked for, when that
/// is longer, and up to a second more.
pub fn retry_wait_ms(attempt: u32, retry_after_ms: Option<i64>, random: f64) -> i64 {
    let exponential = AZURE_METRIC_FIRST_RETRY_WAIT_MS
        .saturating_mul(2i64.saturating_pow(attempt))
        .min(AZURE_METRIC_MAX_RETRY_WAIT_MS);
    let fraction = if random.is_finite() {
        random.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let half = exponential as f64 / 2.0;
    let jittered = (half + fraction * half).round() as i64;
    match retry_after_ms {
        Some(asked) if asked > jittered => {
            (asked as f64 + fraction * AZURE_METRIC_RETRY_JITTER_MS as f64).round() as i64
        }
        _ => jittered,
    }
}

/// A read group's metrics in calls, [`max_metrics_per_resource`] at most each, so every metric
/// of a call is served with every aggregation the call names (its own and the others'). A
/// metric's served aggregations are its definition's, or its own alone where they are unknown
/// or it is named in `own_aggregation_only` (lowercased names). The metrics served with fewest
/// aggregations are placed first, so they are not left without a call the others filled; each
/// call keeps the metrics in their order (`partitionAzureMetricCalls`).
pub fn partition_calls(
    metrics: &[SelectedMetric],
    own_aggregation_only: &HashSet<String>,
) -> Vec<Vec<SelectedMetric>> {
    let max = max_metrics_per_resource().max(1);
    struct Item {
        index: usize,
        own: String,
        allowed: HashSet<String>,
    }
    let items: Vec<Item> = metrics
        .iter()
        .enumerate()
        .map(|(index, metric)| {
            let own = metric.aggregation.trim().to_lowercase();
            let mut allowed: HashSet<String> = HashSet::from([own.clone()]);
            if !own_aggregation_only.contains(&metric.name.to_lowercase()) {
                allowed.extend(
                    metric
                        .supported_aggregations
                        .iter()
                        .map(|aggregation| aggregation.trim().to_lowercase()),
                );
            }
            Item {
                index,
                own,
                allowed,
            }
        })
        .collect();
    let mut order: Vec<&Item> = items.iter().collect();
    order.sort_by_key(|item| (item.allowed.len(), item.index));
    let mut calls: Vec<(Vec<&Item>, HashSet<String>)> = Vec::new();
    for item in order {
        let fits = calls.iter_mut().find(|(members, aggregations)| {
            if members.len() >= max {
                return false;
            }
            let mut named: HashSet<&String> = aggregations.iter().collect();
            named.insert(&item.own);
            std::iter::once(item)
                .chain(members.iter().copied())
                .all(|member| {
                    named
                        .iter()
                        .all(|aggregation| member.allowed.contains(*aggregation))
                })
        });
        match fits {
            Some((members, aggregations)) => {
                members.push(item);
                aggregations.insert(item.own.clone());
            }
            None => calls.push((vec![item], HashSet::from([item.own.clone()]))),
        }
    }
    let mut calls: Vec<Vec<&Item>> = calls
        .into_iter()
        .map(|(mut members, _)| {
            members.sort_by_key(|member| member.index);
            members
        })
        .collect();
    calls.sort_by_key(|members| members.first().map_or(usize::MAX, |member| member.index));
    calls
        .into_iter()
        .map(|members| {
            members
                .into_iter()
                .filter_map(|member| metrics.get(member.index).cloned())
                .collect()
        })
        .collect()
}

/// Where a resource's calls are counted: its subscription and Region
/// (`getAzureMetricPlaceKey`).
pub fn place_key(place: &MetricPlace) -> String {
    format!(
        "{}|{}",
        place.subscription_id.trim().to_lowercase(),
        place.region.trim().to_lowercase()
    )
}

/// Calls of different places taken in turn, so no place holds every worker
/// (`interleaveAzureMetricCalls`).
fn interleave_calls(calls: Vec<Call>) -> Vec<Call> {
    let mut queues: Vec<(String, VecDeque<Call>)> = Vec::new();
    for call in calls {
        match queues.iter_mut().find(|(key, _)| *key == call.place_key) {
            Some((_, queue)) => queue.push_back(call),
            None => queues.push((call.place_key.clone(), VecDeque::from([call]))),
        }
    }
    let mut ordered = Vec::new();
    loop {
        let mut took = false;
        for (_, queue) in &mut queues {
            if let Some(next) = queue.pop_front() {
                ordered.push(next);
                took = true;
            }
        }
        if !took {
            return ordered;
        }
    }
}

/// At most so many at once, per key - fewer once the cloud says it is busy
/// (`CloudKeyedLimiter`). Work that shares a key (a subscription and Region) runs `limit` at a
/// time, and each time the cloud says it is busy ([`KeyedLimiter::slow_down`]) that key's limit
/// halves, to one at least, for the rest of the work. Waiters are served in the order they came.
#[derive(Debug)]
pub struct KeyedLimiter {
    initial: usize,
    keys: Mutex<HashMap<String, KeySlots>>,
}

#[derive(Debug, Default)]
struct KeySlots {
    limit: Option<usize>,
    running: usize,
    waiting: VecDeque<tokio::sync::oneshot::Sender<()>>,
}

/// Gives a key's slot back when its work ends, however it ends.
struct Slot<'a> {
    limiter: &'a KeyedLimiter,
    key: &'a str,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.limiter.release(self.key);
    }
}

impl KeyedLimiter {
    /// `limit` at once per key.
    pub fn new(limit: usize) -> Self {
        Self {
            initial: limit.max(1),
            keys: Mutex::new(HashMap::new()),
        }
    }

    /// How many of the key's may run at once now (`getLimit`).
    pub fn limit(&self, key: &str) -> usize {
        self.keys
            .lock()
            .get(key)
            .and_then(|slots| slots.limit)
            .unwrap_or(self.initial)
    }

    /// The cloud said the key's place is busy: half as many of its at once from now
    /// (`slowDown`).
    pub fn slow_down(&self, key: &str) {
        let mut keys = self.keys.lock();
        let slots = keys.entry(key.to_string()).or_default();
        let limit = slots.limit.unwrap_or(self.initial);
        slots.limit = Some((limit / 2).max(1));
    }

    /// Runs `work` once the key has a slot for it.
    pub async fn run<T>(&self, key: &str, work: impl Future<Output = T>) -> T {
        let waiter = {
            let mut keys = self.keys.lock();
            let slots = keys.entry(key.to_string()).or_default();
            if slots.running < slots.limit.unwrap_or(self.initial) {
                slots.running += 1;
                None
            } else {
                let (sender, receiver) = tokio::sync::oneshot::channel();
                slots.waiting.push_back(sender);
                Some(receiver)
            }
        };
        if let Some(receiver) = waiter {
            // The slot is handed over with the message; a dropped sender hands none, which only
            // a limiter that is gone does.
            let _ = receiver.await;
        }
        let _slot = Slot { limiter: self, key };
        work.await
    }

    /// A slot freed: the next waiter takes it, while the key's limit allows.
    fn release(&self, key: &str) {
        let mut keys = self.keys.lock();
        let Some(slots) = keys.get_mut(key) else {
            return;
        };
        slots.running = slots.running.saturating_sub(1);
        let limit = slots.limit.unwrap_or(self.initial);
        while slots.running < limit {
            let Some(next) = slots.waiting.pop_front() else {
                break;
            };
            slots.running += 1;
            if next.send(()).is_ok() {
                break;
            }
            // Its waiter is gone: the slot is the next one's.
            slots.running = slots.running.saturating_sub(1);
        }
    }
}

/// Some metrics of one resource's read group, as a round asks for them (`AzureMetricPiece`).
#[derive(Debug, Clone)]
struct Piece {
    /// The request it is of.
    index: usize,
    group: CallGroup,
    /// Lowercased names of its metrics asked with their own aggregation alone.
    own_aggregation_only: HashSet<String>,
    /// Never in a batch: a batch was refused, or left the resource out.
    is_single: bool,
    /// Asked again because Azure was busy: the round waits before it.
    is_busy: bool,
    /// What each metric's last failure was, should no round get it.
    last_failure: HashMap<String, MetricFailure>,
}

/// One call of a round (`AzureMetricCall`).
#[derive(Debug, Clone)]
struct Call {
    place_key: String,
    /// The requests it reads, by index: one, or a batch's.
    indexes: Vec<usize>,
    is_batch: bool,
    group: CallGroup,
    metrics: Vec<SelectedMetric>,
    /// The round's pieces it reads, by their place in the round.
    pieces: Vec<usize>,
}

/// What a call came to (`AzureMetricCallOutcome`).
enum Outcome {
    Answered(HashMap<String, MetricsAnswer>),
    CutShort,
    Failed {
        error: CloudError,
        is_throttle: bool,
    },
}

/// What a round asks again, by resource, read group, split and whether it waits for Azure to be
/// less busy.
#[derive(Default)]
struct NextPieces {
    at: HashMap<String, usize>,
    pieces: Vec<Piece>,
}

/// One metric a round asks again, and how.
struct Again<'a> {
    piece: &'a Piece,
    metric: &'a SelectedMetric,
    is_single: bool,
    is_busy: bool,
    is_own_aggregation_only: bool,
    failure: Option<MetricFailure>,
}

impl NextPieces {
    fn ask_again(&mut self, again: Again<'_>) {
        // What waits for Azure to be less busy is asked apart from what need not.
        let key = format!(
            "{}\n{}\n{}\n{}",
            again.piece.index,
            again.piece.group.group_key,
            again.piece.group.split_by.as_deref().unwrap_or(""),
            if again.is_busy { "busy" } else { "" }
        );
        let at = match self.at.get(&key) {
            Some(at) => *at,
            None => {
                self.pieces.push(Piece {
                    index: again.piece.index,
                    group: CallGroup {
                        metrics: Vec::new(),
                        ..again.piece.group.clone()
                    },
                    own_aggregation_only: again.piece.own_aggregation_only.clone(),
                    is_single: again.piece.is_single,
                    is_busy: false,
                    last_failure: again.piece.last_failure.clone(),
                });
                self.at.insert(key, self.pieces.len() - 1);
                self.pieces.len() - 1
            }
        };
        let Some(piece) = self.pieces.get_mut(at) else {
            return;
        };
        let name = again.metric.name.to_lowercase();
        if !piece
            .group
            .metrics
            .iter()
            .any(|metric| metric.name.to_lowercase() == name)
        {
            piece.group.metrics.push(again.metric.clone());
        }
        piece.is_single |= again.is_single;
        piece.is_busy |= again.is_busy;
        if again.is_own_aggregation_only {
            piece.own_aggregation_only.insert(name.clone());
        }
        if let Some(failure) = again.failure {
            piece.last_failure.insert(name, failure);
        }
    }
}

/// What the read cannot ask again - it has no time left to wait for Azure to be less busy, or no
/// round left - is not read, with the failure that last said why (`giveUp`).
fn give_up(result: &mut ReadResult, pieces: &[Piece]) {
    for piece in pieces {
        let Some(read) = result.reads.get_mut(piece.index) else {
            continue;
        };
        for metric in &piece.group.metrics {
            let failure = piece.last_failure.get(&metric.name.to_lowercase());
            // Busy, as its last answer said; or a refused batch's, which says nothing of whether
            // the metric is served.
            let kind = if !piece.is_busy {
                NotReadKind::Failed
            } else {
                failure.map_or(NotReadKind::Throttled, |failure| {
                    classify_failure(&failure.code, &failure.message)
                })
            };
            read.not_read.push(NotRead {
                metric: metric.clone(),
                kind,
                code: failure
                    .map(|failure| failure.code.clone())
                    .unwrap_or_default(),
                message: failure
                    .map(|failure| failure.message.clone())
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| "Azure Monitor was busy.".to_string()),
                is_unresolved: false,
            });
        }
    }
}

/// Reads metrics of many resources in rounds (`AzureMetricReader`).
pub struct MetricReader<'a> {
    api: &'a dyn MetricsApi,
    budget: &'a ReadBudget,
    /// Whether a resource may be read in a batch: not where Azure refused its batches lately.
    can_batch: &'a (dyn Fn(&MetricPlace) -> bool + Send + Sync),
    concurrency: usize,
    limiter: KeyedLimiter,
    /// The batch API's sign-in failed this read: no more batches.
    batch_sign_in_failure: Mutex<Option<CloudError>>,
}

impl std::fmt::Debug for MetricReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetricReader")
            .field("concurrency", &self.concurrency)
            .field("limiter", &self.limiter)
            .finish_non_exhaustive()
    }
}

impl<'a> MetricReader<'a> {
    /// A reader asking `api`, from `budget`, batching the resources `can_batch` lets it.
    pub fn new(
        api: &'a dyn MetricsApi,
        budget: &'a ReadBudget,
        can_batch: &'a (dyn Fn(&MetricPlace) -> bool + Send + Sync),
    ) -> Self {
        Self {
            api,
            budget,
            can_batch,
            concurrency: AZURE_METRIC_CONCURRENCY,
            limiter: KeyedLimiter::new(AZURE_METRIC_CALLS_PER_PLACE),
            batch_sign_in_failure: Mutex::new(None),
        }
    }

    /// Every request's metrics, in rounds: the first asks for all of them, each later one for
    /// what Azure was busy for, or asked with other aggregations than its own, in the round
    /// before. `batch: false` asks a resource at a time. A refused credential fails the read.
    pub async fn read(
        &self,
        requests: &[MetricRequest],
        batch: bool,
    ) -> Result<ReadResult, CloudError> {
        let mut result = ReadResult {
            reads: requests
                .iter()
                .map(|request| ResourceRead::of(request.place.clone()))
                .collect(),
            ..ReadResult::default()
        };
        let mut pieces: Vec<Piece> = Vec::new();
        for (index, request) in requests.iter().enumerate() {
            for group in &request.groups {
                if !group.metrics.is_empty() {
                    pieces.push(Piece {
                        index,
                        group: group.clone(),
                        own_aggregation_only: HashSet::new(),
                        is_single: !batch,
                        is_busy: false,
                        last_failure: HashMap::new(),
                    });
                }
            }
        }
        for round in 0..AZURE_METRIC_ROUNDS {
            if pieces.is_empty() {
                break;
            }
            if round > 0 && pieces.iter().any(|piece| piece.is_busy) {
                let attempt = u32::try_from(round - 1).unwrap_or(u32::MAX);
                let wait = retry_wait_ms(attempt, None, self.api.random());
                if self.can_wait(wait) {
                    self.budget.or_end(self.api.sleep(wait)).await;
                } else {
                    // No time left to wait for what was busy: the rest is asked now.
                    let (busy, rest): (Vec<Piece>, Vec<Piece>) =
                        pieces.into_iter().partition(|piece| piece.is_busy);
                    give_up(&mut result, &busy);
                    pieces = rest;
                    if pieces.is_empty() {
                        break;
                    }
                }
            }
            let mut calls = self.plan(requests, &pieces);
            if calls.iter().any(|call| call.is_batch)
                && !self.can_sign_in_for_batches(&mut result).await
            {
                calls = self.plan(requests, &pieces);
            }
            let outcomes = self.run_calls(requests, &calls).await;
            result.calls += calls.len();
            result.batch_calls += calls.iter().filter(|call| call.is_batch).count();
            pieces = settle(
                requests,
                &mut result,
                &pieces,
                &calls,
                outcomes,
                round + 1 >= AZURE_METRIC_ROUNDS,
            )?;
        }
        // What the last round left to ask - a batch it refused - is not read.
        give_up(&mut result, &pieces);
        Ok(result)
    }

    /// A wait leaves the read [`AZURE_METRIC_RETRY_MARGIN_MS`] of its time at least.
    fn can_wait(&self, wait_ms: i64) -> bool {
        let remaining = i64::try_from(self.budget.remaining().as_millis()).unwrap_or(i64::MAX);
        remaining.saturating_sub(wait_ms) >= AZURE_METRIC_RETRY_MARGIN_MS
    }

    /// A token for Azure Monitor's data plane, asked once before the first batch: false when it
    /// cannot be had, and every batch is then asked a resource at a time
    /// (`canSignInForBatches`).
    async fn can_sign_in_for_batches(&self, result: &mut ReadResult) -> bool {
        if self.batch_sign_in_failure.lock().is_some() {
            return false;
        }
        match self.api.sign_in_for_batches().await {
            Ok(()) => true,
            Err(error) => {
                *self.batch_sign_in_failure.lock() = Some(error.clone());
                result.batch_sign_in_failure = Some(error);
                false
            }
        }
    }

    fn is_batchable(&self, place: &MetricPlace, piece: &Piece) -> bool {
        self.batch_sign_in_failure.lock().is_none()
            && !piece.is_single
            && (piece.group.split_by.is_none() || piece.group.batches_split)
            && self.api.can_batch_metrics(&place.region)
            && (self.can_batch)(place)
    }

    /// A round's calls (`plan`): each piece's metrics in calls of aggregations they are all
    /// served with ([`partition_calls`]); those of resources of one subscription, Region and type
    /// read with the same metrics in the same window in batches of
    /// [`AZURE_METRICS_BATCH_MAX_RESOURCES`], the rest a resource at a time - and a batch of one
    /// is a resource's own call. Batches first: a read that reaches its limit has read the most
    /// resources.
    fn plan(&self, requests: &[MetricRequest], pieces: &[Piece]) -> Vec<Call> {
        let mut singles: Vec<Call> = Vec::new();
        let mut batches: Vec<(CallGroup, Vec<SelectedMetric>, Vec<usize>)> = Vec::new();
        let mut batch_at: HashMap<String, usize> = HashMap::new();
        for (at, piece) in pieces.iter().enumerate() {
            let Some(request) = requests.get(piece.index) else {
                continue;
            };
            let place = &request.place;
            for metrics in partition_calls(&piece.group.metrics, &piece.own_aggregation_only) {
                if !self.is_batchable(place, piece) {
                    singles.push(Call {
                        place_key: place_key(place),
                        indexes: vec![piece.index],
                        is_batch: false,
                        group: piece.group.clone(),
                        metrics,
                        pieces: vec![at],
                    });
                    continue;
                }
                let key = [
                    place_key(place),
                    place.resource_type.trim().to_lowercase(),
                    piece.group.group_key.clone(),
                    piece.group.grain.clone(),
                    piece.group.window.start.timestamp_millis().to_string(),
                    piece.group.window.end.timestamp_millis().to_string(),
                    metrics
                        .iter()
                        .map(|metric| {
                            format!(
                                "{}:{}",
                                metric.name.to_lowercase(),
                                metric.aggregation.to_lowercase()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(","),
                    // A split batch's filter, top and order are its resources' alike.
                    piece.group.split_by.clone().unwrap_or_default(),
                    piece
                        .group
                        .top
                        .map(|top| top.to_string())
                        .unwrap_or_default(),
                    piece.group.order_by.clone().unwrap_or_default(),
                ]
                .join("\n");
                match batch_at.get(&key) {
                    Some(slot) => {
                        if let Some((_, _, members)) = batches.get_mut(*slot) {
                            members.push(at);
                        }
                    }
                    None => {
                        batch_at.insert(key, batches.len());
                        batches.push((piece.group.clone(), metrics, vec![at]));
                    }
                }
            }
        }
        let mut calls: Vec<Call> = Vec::new();
        for (group, metrics, members) in batches {
            for chunk in members.chunks(AZURE_METRICS_BATCH_MAX_RESOURCES) {
                let Some(first) = chunk.first().and_then(|at| pieces.get(*at)) else {
                    continue;
                };
                let Some(request) = requests.get(first.index) else {
                    continue;
                };
                let is_batch = chunk.len() > 1;
                calls.push(Call {
                    place_key: place_key(&request.place),
                    indexes: chunk
                        .iter()
                        .filter_map(|at| pieces.get(*at))
                        .map(|piece| piece.index)
                        .collect(),
                    is_batch,
                    group: if is_batch {
                        group.clone()
                    } else {
                        first.group.clone()
                    },
                    metrics: metrics.clone(),
                    pieces: chunk.to_vec(),
                });
            }
        }
        calls.extend(singles);
        interleave_calls(calls)
    }

    /// A round's calls, [`AZURE_METRIC_CONCURRENCY`] at once and
    /// [`AZURE_METRIC_CALLS_PER_PLACE`] per place, their outcomes in the calls' order.
    async fn run_calls(&self, requests: &[MetricRequest], calls: &[Call]) -> Vec<Outcome> {
        let asked: Vec<_> = calls
            .iter()
            .enumerate()
            .map(|(at, call)| async move {
                let outcome = self
                    .limiter
                    .run(&call.place_key, self.ask(requests, call))
                    .await;
                (at, outcome)
            })
            .collect();
        let mut outcomes: Vec<(usize, Outcome)> = stream::iter(asked)
            .buffer_unordered(self.concurrency.max(1))
            .collect()
            .await;
        outcomes.sort_by_key(|(at, _)| *at);
        outcomes.into_iter().map(|(_, outcome)| outcome).collect()
    }

    /// One call, asked again while Azure is too busy to answer it - after [`retry_wait_ms`], and
    /// with fewer calls of its place at once from then - [`AZURE_METRIC_CALL_TRIES`] times in
    /// all, while the read has the time (`ask`).
    async fn ask(&self, requests: &[MetricRequest], call: &Call) -> Outcome {
        let Some(first) = call
            .indexes
            .first()
            .and_then(|index| requests.get(*index))
            .map(|request| &request.place)
        else {
            return Outcome::Answered(HashMap::new());
        };
        let resource_ids: Vec<String> = call
            .indexes
            .iter()
            .filter_map(|index| requests.get(*index))
            .map(|request| request.place.arm_id.clone())
            .collect();
        let mut attempt: u32 = 0;
        loop {
            let answered = if call.is_batch {
                self.api
                    .get_metrics_batch(first, &resource_ids, &call.group, &call.metrics)
                    .await
            } else {
                self.api
                    .get_metrics(&first.arm_id, &call.group, &call.metrics)
                    .await
                    .map(|answer| HashMap::from([(first.arm_id.to_lowercase(), answer)]))
            };
            let (error, retry_after_ms) = match answered {
                Ok(answers) => return Outcome::Answered(answers),
                Err(CallFailure::BudgetSpent) => return Outcome::CutShort,
                Err(CallFailure::Failed {
                    error,
                    retry_after_ms,
                }) => (error, retry_after_ms),
            };
            if is_unsupported_metrics_refusal(&error) || !is_metric_throttle(&error) {
                return Outcome::Failed {
                    error,
                    is_throttle: false,
                };
            }
            self.limiter.slow_down(&call.place_key);
            let wait = retry_wait_ms(attempt, retry_after_ms, self.api.random());
            if attempt + 1 >= AZURE_METRIC_CALL_TRIES || !self.can_wait(wait) {
                return Outcome::Failed {
                    error,
                    is_throttle: true,
                };
            }
            self.budget.or_end(self.api.sleep(wait)).await;
            attempt += 1;
        }
    }
}

/// What a round's calls brought (`settle`): each resource's series and the metrics Azure would
/// not answer, and the pieces the next round asks again for - what Azure was busy for, what a
/// refused batch held, and what was asked with other aggregations than its own and said it was
/// not served. A refused credential fails the read.
fn settle(
    requests: &[MetricRequest],
    result: &mut ReadResult,
    pieces: &[Piece],
    calls: &[Call],
    outcomes: Vec<Outcome>,
    is_last_round: bool,
) -> Result<Vec<Piece>, CloudError> {
    let mut next = NextPieces::default();
    let mut authentication_failure: Option<CloudError> = None;
    let unsupported = |metric: &SelectedMetric, code: &str, message: &str| NotRead {
        metric: metric.clone(),
        kind: NotReadKind::Unsupported,
        code: code.to_string(),
        message: message.to_string(),
        is_unresolved: true,
    };

    for (call, outcome) in calls.iter().zip(outcomes) {
        let call_pieces = || call.pieces.iter().filter_map(|at| pieces.get(*at));
        match outcome {
            Outcome::CutShort => {
                for index in &call.indexes {
                    if let Some(read) = result.reads.get_mut(*index) {
                        read.is_cut_short = true;
                    }
                }
            }
            Outcome::Failed { error, is_throttle } => {
                let failure = call_failure(&error);
                let text = call_failure_text(&error);
                let is_unresolved = !is_throttle && is_unresolved_resource_failure("", &text);
                if call.is_batch && !is_throttle {
                    // Refused: its resources are asked one at a time, now - but one the refusal
                    // names as not resolved, whose metrics are not served. A batch refused for
                    // one is not refused for the type.
                    let named: HashSet<String> = if is_unresolved {
                        resource_ids_named(&text).into_iter().collect()
                    } else {
                        HashSet::new()
                    };
                    let named_pieces: HashSet<usize> = call_pieces()
                        .map(|piece| piece.index)
                        .filter(|index| {
                            result.reads.get(*index).is_some_and(|read| {
                                named.contains(&read.place.arm_id.to_lowercase())
                            })
                        })
                        .collect();
                    let is_for_one = !named_pieces.is_empty();
                    if !is_for_one {
                        if let Some(first) = call.indexes.first().and_then(|i| requests.get(*i)) {
                            result.batch_refusals.push(BatchRefusal {
                                place: first.place.clone(),
                                error: error.clone(),
                            });
                        }
                    }
                    for piece in call_pieces() {
                        let named_here = named_pieces.contains(&piece.index);
                        for metric in &call.metrics {
                            if named_here {
                                if let Some(read) = result.reads.get_mut(piece.index) {
                                    read.not_read.push(unsupported(
                                        metric,
                                        &failure.code,
                                        &failure.message,
                                    ));
                                }
                                continue;
                            }
                            next.ask_again(Again {
                                piece,
                                metric,
                                is_single: true,
                                is_busy: false,
                                is_own_aggregation_only: false,
                                failure: Some(MetricFailure {
                                    metric_name: metric.name.clone(),
                                    ..failure.clone()
                                }),
                            });
                        }
                    }
                    continue;
                }
                for index in &call.indexes {
                    let Some(read) = result.reads.get_mut(*index) else {
                        continue;
                    };
                    if !call.is_batch && is_unsupported_metrics_refusal(&error) {
                        read.refusal.get_or_insert_with(|| error.clone());
                        continue;
                    }
                    // Asked on its own, so what Azure could not resolve is the resource.
                    if !call.is_batch && is_unresolved {
                        for metric in &call.metrics {
                            read.not_read.push(unsupported(
                                metric,
                                &failure.code,
                                &failure.message,
                            ));
                        }
                        continue;
                    }
                    if !call.is_batch && error.kind == FailureKind::Authentication {
                        authentication_failure.get_or_insert_with(|| error.clone());
                    }
                    read.failure.get_or_insert_with(|| error.clone());
                    for metric in &call.metrics {
                        read.not_read.push(NotRead {
                            metric: metric.clone(),
                            kind: if is_throttle {
                                NotReadKind::Throttled
                            } else {
                                NotReadKind::Failed
                            },
                            code: failure.code.clone(),
                            message: failure.message.clone(),
                            is_unresolved: false,
                        });
                    }
                }
            }
            Outcome::Answered(answers) => {
                result.groups_read.insert(call.group.group_key.clone());
                let aggregations = call_aggregations(&call.metrics).len();
                for piece in call_pieces() {
                    let Some(read) = result.reads.get_mut(piece.index) else {
                        continue;
                    };
                    let Some(answer) = answers.get(&read.place.arm_id.to_lowercase()) else {
                        // A batch's answer that left it out: asked on its own, now.
                        for metric in &call.metrics {
                            next.ask_again(Again {
                                piece,
                                metric,
                                is_single: true,
                                is_busy: false,
                                is_own_aggregation_only: false,
                                failure: Some(MetricFailure {
                                    metric_name: metric.name.clone(),
                                    code: String::new(),
                                    message: "Azure Monitor's batch answer left the resource out."
                                        .to_string(),
                                }),
                            });
                        }
                        continue;
                    };
                    read.answered_calls += 1;
                    read.series.extend(
                        answer
                            .series
                            .iter()
                            .map(|series| (series.clone(), call.group.grain.clone())),
                    );
                    if call.group.reports_capped {
                        read.capped.extend(answer.capped.iter().cloned());
                    }
                    let failures: HashMap<String, &MetricFailure> = answer
                        .failures
                        .iter()
                        .map(|failure| (failure.metric_name.to_lowercase(), failure))
                        .collect();
                    for metric in &call.metrics {
                        let Some(failure) = failures.get(&metric.name.to_lowercase()) else {
                            read.read.push(metric.clone());
                            continue;
                        };
                        if is_unresolved_resource_failure(&failure.code, &failure.message) {
                            // Azure could not resolve the resource it names - this one, or this
                            // one alone in the call - so it serves none of its metrics. One of a
                            // batch it does not name is asked on its own: its own answer says
                            // whether it is the one.
                            if !call.is_batch
                                || resource_ids_named(&failure.message)
                                    .contains(&read.place.arm_id.to_lowercase())
                            {
                                read.not_read.push(unsupported(
                                    metric,
                                    &failure.code,
                                    &failure.message,
                                ));
                                continue;
                            }
                            if !is_last_round {
                                next.ask_again(Again {
                                    piece,
                                    metric,
                                    is_single: true,
                                    is_busy: false,
                                    is_own_aggregation_only: false,
                                    failure: Some((*failure).clone()),
                                });
                                continue;
                            }
                            // No round left to ask it alone: not read, and asked at the next.
                            read.not_read.push(NotRead {
                                metric: metric.clone(),
                                kind: NotReadKind::Failed,
                                code: failure.code.clone(),
                                message: failure.message.clone(),
                                is_unresolved: false,
                            });
                            continue;
                        }
                        let kind = classify_failure(&failure.code, &failure.message);
                        if !is_last_round && is_retryable_metric_failure(failure) {
                            next.ask_again(Again {
                                piece,
                                metric,
                                is_single: false,
                                is_busy: true,
                                is_own_aggregation_only: false,
                                failure: Some((*failure).clone()),
                            });
                            continue;
                        }
                        if !is_last_round && kind == NotReadKind::Unsupported && aggregations > 1 {
                            next.ask_again(Again {
                                piece,
                                metric,
                                is_single: false,
                                is_busy: false,
                                is_own_aggregation_only: true,
                                failure: Some((*failure).clone()),
                            });
                            continue;
                        }
                        read.not_read.push(NotRead {
                            metric: metric.clone(),
                            kind,
                            code: failure.code.clone(),
                            message: failure.message.clone(),
                            is_unresolved: false,
                        });
                    }
                }
            }
        }
    }
    match authentication_failure {
        Some(error) => Err(error),
        None => Ok(next.pieces),
    }
}

#[cfg(test)]
mod tests {
    use super::super::windows::MetricWindow;
    use super::*;
    use chrono::{DateTime, Utc};
    use std::sync::atomic::{AtomicUsize, Ordering};

    impl<'a> MetricReader<'a> {
        /// How many calls a place may make at once now (`getCallsPerPlace`).
        fn calls_per_place(&self, place: &MetricPlace) -> usize {
            self.limiter.limit(&place_key(place))
        }
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn metric(name: &str, aggregation: &str, supported: &[&str]) -> SelectedMetric {
        SelectedMetric {
            name: name.to_string(),
            aggregation: aggregation.to_string(),
            grain: "PT1M".to_string(),
            unit: "Count".to_string(),
            supported_aggregations: supported.iter().map(|s| (*s).to_string()).collect(),
            ..SelectedMetric::default()
        }
    }

    fn group(metrics: Vec<SelectedMetric>) -> CallGroup {
        CallGroup {
            group_key: "PT1M".to_string(),
            grain: "PT1M".to_string(),
            window: MetricWindow {
                period_seconds: 60,
                start: at("2026-12-18T09:00:00Z"),
                end: at("2026-12-18T10:00:00Z"),
            },
            metrics,
            split_by: None,
            top: None,
            order_by: None,
            batches_split: false,
            reports_capped: true,
        }
    }

    fn place(name: &str, region: &str) -> MetricPlace {
        MetricPlace {
            arm_id: format!(
                "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/{name}"
            ),
            subscription_id: "11111111-2222-3333-4444-555555555555".to_string(),
            region: region.to_string(),
            resource_type: "Microsoft.Compute/virtualMachines".to_string(),
        }
    }

    fn series(name: &str, value: f64) -> MetricSeries {
        MetricSeries {
            metric_name: name.to_string(),
            unit: "Count".to_string(),
            points: vec![super::super::payload::CloudMetricPoint { time_ms: 0, value }],
            dimensions: Vec::new(),
        }
    }

    fn answer_of(
        metrics: &[SelectedMetric],
        failing: &HashMap<String, MetricFailure>,
    ) -> MetricsAnswer {
        MetricsAnswer {
            series: metrics
                .iter()
                .filter(|metric| !failing.contains_key(&metric.name))
                .map(|metric| series(&metric.name, 1.0))
                .collect(),
            failures: metrics
                .iter()
                .filter_map(|metric| failing.get(&metric.name).cloned())
                .collect(),
            capped: Vec::new(),
        }
    }

    /// A scripted Azure Monitor: what each call answers, and what was asked.
    #[derive(Default)]
    struct FakeApi {
        /// Single calls, as "<resource name>:<metric names>".
        singles: Mutex<Vec<String>>,
        /// Batch calls, as "<resource names>:<metric names>".
        batches: Mutex<Vec<String>>,
        /// Batches are refused with this error.
        refuse_batches: Mutex<Option<CloudError>>,
        /// The data plane's sign-in is refused.
        refuse_sign_in: Mutex<bool>,
        /// The first so many calls are throttled.
        throttle_first: AtomicUsize,
        /// Each metric's own error in an answer, while it has tries left.
        metric_failures: Mutex<HashMap<String, (MetricFailure, usize)>>,
        /// The waits asked for.
        slept: Mutex<Vec<i64>>,
    }

    fn short_name(arm_id: &str) -> String {
        arm_id.rsplit('/').next().unwrap_or("").to_string()
    }

    fn names(metrics: &[SelectedMetric]) -> String {
        metrics
            .iter()
            .map(|metric| metric.name.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }

    impl FakeApi {
        fn throttled(&self) -> Option<CallFailure> {
            let left = self.throttle_first.load(Ordering::SeqCst);
            if left == 0 {
                return None;
            }
            self.throttle_first.store(left - 1, Ordering::SeqCst);
            Some(CallFailure::Failed {
                error: CloudError::from_status(
                    "Azure metrics request failed with HTTP 429: Too many requests.",
                    429,
                    String::new(),
                ),
                retry_after_ms: Some(5_000),
            })
        }

        fn failing(&self, metrics: &[SelectedMetric]) -> HashMap<String, MetricFailure> {
            let mut failing = HashMap::new();
            let mut kept = self.metric_failures.lock();
            for metric in metrics {
                if let Some((failure, left)) = kept.get_mut(&metric.name) {
                    if *left > 0 {
                        *left -= 1;
                        failing.insert(metric.name.clone(), failure.clone());
                    }
                }
            }
            failing
        }
    }

    #[async_trait::async_trait]
    impl MetricsApi for FakeApi {
        fn can_batch_metrics(&self, region: &str) -> bool {
            region != "global"
        }

        async fn sign_in_for_batches(&self) -> Result<(), CloudError> {
            if *self.refuse_sign_in.lock() {
                let mut error = CloudError::from_status(
                    "Microsoft Entra ID did not sign the app in (HTTP 401): AADSTS500011.",
                    401,
                    String::new(),
                );
                error.kind = FailureKind::Authentication;
                return Err(error);
            }
            Ok(())
        }

        async fn get_metrics(
            &self,
            resource_id: &str,
            _group: &CallGroup,
            metrics: &[SelectedMetric],
        ) -> Result<MetricsAnswer, CallFailure> {
            self.singles
                .lock()
                .push(format!("{}:{}", short_name(resource_id), names(metrics)));
            if let Some(throttled) = self.throttled() {
                return Err(throttled);
            }
            Ok(answer_of(metrics, &self.failing(metrics)))
        }

        async fn get_metrics_batch(
            &self,
            _place: &MetricPlace,
            resource_ids: &[String],
            _group: &CallGroup,
            metrics: &[SelectedMetric],
        ) -> Result<HashMap<String, MetricsAnswer>, CallFailure> {
            self.batches.lock().push(format!(
                "{}:{}",
                resource_ids
                    .iter()
                    .map(|id| short_name(id))
                    .collect::<Vec<_>>()
                    .join("+"),
                names(metrics)
            ));
            if let Some(error) = self.refuse_batches.lock().clone() {
                return Err(CallFailure::Failed {
                    error,
                    retry_after_ms: None,
                });
            }
            let failing = self.failing(metrics);
            Ok(resource_ids
                .iter()
                .map(|id| (id.to_lowercase(), answer_of(metrics, &failing)))
                .collect())
        }

        async fn sleep(&self, wait_ms: i64) {
            self.slept.lock().push(wait_ms);
        }

        fn random(&self) -> f64 {
            0.5
        }
    }

    fn request(place: MetricPlace, metrics: Vec<SelectedMetric>) -> MetricRequest {
        MetricRequest {
            place,
            groups: vec![group(metrics)],
        }
    }

    fn budget() -> ReadBudget {
        ReadBudget::new(1_000, Duration::from_secs(540))
    }

    fn always(_: &MetricPlace) -> bool {
        true
    }

    /// A read's result, which a test expects to be answered.
    fn settled(read: Result<ReadResult, CloudError>) -> ReadResult {
        assert!(read.is_ok(), "{read:?}");
        read.unwrap_or_default()
    }

    #[tokio::test]
    async fn resources_of_a_place_and_type_share_batches_and_one_alone_is_its_own_call() {
        let api = FakeApi::default();
        let budget = budget();
        let reader = MetricReader::new(&api, &budget, &always);
        let cpu = metric("Percentage CPU", "Average", &["Average", "Maximum"]);
        let requests = vec![
            request(place("a", "westeurope"), vec![cpu.clone()]),
            request(place("b", "westeurope"), vec![cpu.clone()]),
            request(place("c", "northeurope"), vec![cpu.clone()]),
            request(place("d", "global"), vec![cpu.clone()]),
        ];
        let read = reader.read(&requests, true).await;
        assert!(read.is_ok(), "{read:?}");
        let Ok(read) = read else {
            return;
        };
        assert_eq!(*api.batches.lock(), vec!["a+b:Percentage CPU".to_string()]);
        let mut singles = api.singles.lock().clone();
        singles.sort();
        assert_eq!(singles, vec!["c:Percentage CPU", "d:Percentage CPU"]);
        assert_eq!((read.calls, read.batch_calls), (3, 1));
        assert!(read
            .reads
            .iter()
            .all(|resource| resource.answered_calls == 1 && resource.series.len() == 1));
        assert!(read.groups_read.contains("PT1M"));

        // Asked a resource at a time, nothing is batched.
        let api = FakeApi::default();
        let reader = MetricReader::new(&api, &budget, &always);
        assert!(reader.read(&requests[..2], false).await.is_ok());
        assert!(api.batches.lock().is_empty());
        assert_eq!(api.singles.lock().len(), 2);
    }

    #[tokio::test]
    async fn a_refused_batch_is_read_a_resource_at_a_time_and_said() {
        let api = FakeApi::default();
        *api.refuse_batches.lock() = Some(CloudError::from_status(
            "Azure metrics batch request failed with HTTP 403: The client does not have authorization.",
            403,
            String::new(),
        ));
        let budget = budget();
        let reader = MetricReader::new(&api, &budget, &always);
        let cpu = metric("Percentage CPU", "Average", &[]);
        let requests = vec![
            request(place("a", "westeurope"), vec![cpu.clone()]),
            request(place("b", "westeurope"), vec![cpu.clone()]),
        ];
        let read = settled(reader.read(&requests, true).await);
        assert_eq!(api.batches.lock().len(), 1);
        assert_eq!(api.singles.lock().len(), 2);
        assert_eq!(read.batch_refusals.len(), 1);
        assert_eq!(read.batch_refusals[0].error.status, Some(403));
        assert!(read
            .reads
            .iter()
            .all(|resource| resource.answered_calls == 1 && resource.not_read.is_empty()));
    }

    #[tokio::test]
    async fn a_refused_data_plane_sign_in_reads_every_batch_a_resource_at_a_time() {
        let api = FakeApi::default();
        *api.refuse_sign_in.lock() = true;
        let budget = budget();
        let reader = MetricReader::new(&api, &budget, &always);
        let cpu = metric("Percentage CPU", "Average", &[]);
        let requests = vec![
            request(place("a", "westeurope"), vec![cpu.clone()]),
            request(place("b", "westeurope"), vec![cpu]),
        ];
        let read = settled(reader.read(&requests, true).await);
        assert!(api.batches.lock().is_empty());
        assert_eq!(api.singles.lock().len(), 2);
        assert!(read.batch_sign_in_failure.is_some());
    }

    #[tokio::test]
    async fn a_throttled_call_is_asked_again_after_the_wait_azure_asked_and_its_place_slows_down() {
        let api = FakeApi::default();
        api.throttle_first.store(2, Ordering::SeqCst);
        let budget = budget();
        let reader = MetricReader::new(&api, &budget, &always);
        let requests = vec![request(
            place("a", "westeurope"),
            vec![metric("Percentage CPU", "Average", &[])],
        )];
        let read = settled(reader.read(&requests, true).await);
        assert_eq!(api.singles.lock().len(), 3);
        // 5 s asked, more than the backoff's 1.5 s and 3 s: 5 s and half the jitter.
        assert_eq!(*api.slept.lock(), vec![5_500, 5_500]);
        assert_eq!(read.reads[0].answered_calls, 1);
        assert_eq!(reader.calls_per_place(&requests[0].place), 1);

        // Throttled at every try: Throttled, after four tries.
        let api = FakeApi::default();
        api.throttle_first.store(10, Ordering::SeqCst);
        let reader = MetricReader::new(&api, &budget, &always);
        let read = settled(reader.read(&requests, true).await);
        assert_eq!(api.singles.lock().len(), 4);
        assert_eq!(read.reads[0].not_read.len(), 1);
        assert_eq!(read.reads[0].not_read[0].kind, NotReadKind::Throttled);
        assert!(read.reads[0].failure.is_some());
    }

    #[tokio::test]
    async fn a_busy_metric_is_asked_again_in_a_later_round_and_one_not_served_with_others_alone() {
        let api = FakeApi::default();
        api.metric_failures.lock().insert(
            "Requests".to_string(),
            (
                MetricFailure {
                    metric_name: "Requests".to_string(),
                    code: "Throttled".to_string(),
                    message: "Query was throttled with reason: ServerBusy.".to_string(),
                },
                1,
            ),
        );
        api.metric_failures.lock().insert(
            "Hits".to_string(),
            (
                MetricFailure {
                    metric_name: "Hits".to_string(),
                    code: "BadRequest".to_string(),
                    message: "Sampling type is not found: Sum.".to_string(),
                },
                1,
            ),
        );
        let budget = budget();
        let reader = MetricReader::new(&api, &budget, &always);
        let requests = vec![request(
            place("a", "westeurope"),
            vec![
                metric("Requests", "Total", &["Total", "Average"]),
                metric("Hits", "Average", &["Average", "Total"]),
            ],
        )];
        let read = settled(reader.read(&requests, true).await);
        let singles = api.singles.lock().clone();
        assert_eq!(singles.len(), 3, "{singles:?}");
        assert_eq!(singles[0], "a:Requests,Hits");
        // A round waited for the busy one; each is asked apart in it.
        assert_eq!(*api.slept.lock(), vec![1_500]);
        assert!(read.reads[0].not_read.is_empty(), "{:?}", read.reads[0]);
        assert_eq!(read.reads[0].read.len(), 2);
    }

    #[tokio::test]
    async fn what_azure_does_not_serve_is_said_unsupported_and_an_unresolved_resource_costs_its_batch_nothing(
    ) {
        let api = FakeApi::default();
        api.metric_failures.lock().insert(
            "Hits".to_string(),
            (
                MetricFailure {
                    metric_name: "Hits".to_string(),
                    code: "BadRequest".to_string(),
                    message: "Metric not found.".to_string(),
                },
                1,
            ),
        );
        let budget = budget();
        let reader = MetricReader::new(&api, &budget, &always);
        let requests = vec![request(
            place("a", "westeurope"),
            vec![metric("Hits", "Average", &[])],
        )];
        let read = settled(reader.read(&requests, true).await);
        assert_eq!(
            api.singles.lock().len(),
            1,
            "asked with its own alone already"
        );
        assert_eq!(read.reads[0].not_read[0].kind, NotReadKind::Unsupported);
        assert!(!read.reads[0].not_read[0].is_unresolved);

        // A batch refused for one resource it names: that one's metrics are not served, the
        // other's are asked on its own, and the type's batches are not refused.
        let b = place("b", "westeurope");
        let api = FakeApi::default();
        *api.refuse_batches.lock() = Some(CloudError::from_status(
            format!(
                "Azure metrics batch request failed with HTTP 400: Failed to find resource mapping for provider: Microsoft.Compute, id: {}.",
                b.arm_id
            ),
            400,
            String::new(),
        ));
        let reader = MetricReader::new(&api, &budget, &always);
        let cpu = metric("Percentage CPU", "Average", &[]);
        let requests = vec![
            request(place("a", "westeurope"), vec![cpu.clone()]),
            request(b, vec![cpu]),
        ];
        let read = settled(reader.read(&requests, true).await);
        assert!(read.batch_refusals.is_empty());
        assert_eq!(*api.singles.lock(), vec!["a:Percentage CPU".to_string()]);
        assert!(read.reads[1].not_read[0].is_unresolved);
        assert_eq!(read.reads[1].not_read[0].kind, NotReadKind::Unsupported);
        assert_eq!(read.reads[0].answered_calls, 1);
    }

    #[tokio::test]
    async fn a_spent_budget_cuts_the_read_short_and_a_refused_credential_fails_it() {
        struct Spent;
        #[async_trait::async_trait]
        impl MetricsApi for Spent {
            fn can_batch_metrics(&self, _: &str) -> bool {
                false
            }
            async fn sign_in_for_batches(&self) -> Result<(), CloudError> {
                Ok(())
            }
            async fn get_metrics(
                &self,
                resource_id: &str,
                _: &CallGroup,
                _: &[SelectedMetric],
            ) -> Result<MetricsAnswer, CallFailure> {
                if resource_id.ends_with("/a") {
                    return Err(CallFailure::BudgetSpent);
                }
                let mut error = CloudError::from_status(
                    "Azure metrics request failed with HTTP 401: Unauthorized.",
                    401,
                    String::new(),
                );
                error.kind = FailureKind::Authentication;
                Err(CallFailure::Failed {
                    error,
                    retry_after_ms: None,
                })
            }
            async fn get_metrics_batch(
                &self,
                _: &MetricPlace,
                _: &[String],
                _: &CallGroup,
                _: &[SelectedMetric],
            ) -> Result<HashMap<String, MetricsAnswer>, CallFailure> {
                Ok(HashMap::new())
            }
        }
        let budget = budget();
        let reader = MetricReader::new(&Spent, &budget, &always);
        let cpu = metric("Percentage CPU", "Average", &[]);
        let read = settled(
            reader
                .read(
                    &[request(place("a", "westeurope"), vec![cpu.clone()])],
                    true,
                )
                .await,
        );
        assert!(read.reads[0].is_cut_short);
        let refused = reader
            .read(&[request(place("b", "westeurope"), vec![cpu])], true)
            .await;
        assert!(matches!(refused, Err(error) if error.kind == FailureKind::Authentication));
    }

    #[test]
    fn azures_words_are_sorted_as_node_sorts_them() {
        assert_eq!(
            classify_failure("Throttled", "Query was throttled"),
            NotReadKind::Throttled
        );
        assert_eq!(
            classify_failure(
                "BadRequest",
                "Valid metrics: ThrottledRequestPercentage, TotalRequests"
            ),
            NotReadKind::Unsupported
        );
        assert_eq!(classify_failure("", "Something else."), NotReadKind::Failed);
        assert!(!has_word("throttledrequestpercentage", "throttled"));
        assert!(has_word("query was throttled.", "throttled"));
        assert!(is_metric_throttle(&CloudError::from_status(
            "x",
            529,
            String::new()
        )));
        assert!(!is_metric_throttle(&CloudError::from_status(
            "x",
            400,
            String::new()
        )));
        assert!(is_unsupported_metrics_refusal(&CloudError::from_status(
            "x",
            400,
            "Failed to find metric configuration for provider: Microsoft.Sql".to_string()
        )));
        assert!(is_unresolved_resource_failure(
            "",
            "The request includes a resource that could not be resolved"
        ));
        assert_eq!(
            resource_ids_named(
                "Resource: /subscriptions/1/resourceGroups/RG/providers/Microsoft.Network/networkInterfaces/pe-1.nic.6f1c. And '/subscriptions/2/resourcegroups/b/providers/x/y/z/'"
            ),
            vec![
                "/subscriptions/1/resourcegroups/rg/providers/microsoft.network/networkinterfaces/pe-1.nic.6f1c".to_string(),
                "/subscriptions/2/resourcegroups/b/providers/x/y/z".to_string(),
            ]
        );
        assert!(resource_ids_named("/subscriptions/1/resourceGroups/ /providers/x").is_empty());
    }

    #[test]
    fn waits_double_with_jitter_and_take_azures_when_longer() {
        assert_eq!(retry_wait_ms(0, None, 0.0), 1_000);
        assert_eq!(retry_wait_ms(0, None, 1.0), 2_000);
        assert_eq!(retry_wait_ms(1, None, 0.5), 3_000);
        assert_eq!(retry_wait_ms(10, None, 1.0), AZURE_METRIC_MAX_RETRY_WAIT_MS);
        assert_eq!(retry_wait_ms(0, Some(10_000), 0.25), 10_250);
        assert_eq!(retry_wait_ms(0, Some(500), 1.0), 2_000);
    }

    #[test]
    fn calls_ask_only_aggregations_every_metric_is_served_with() {
        let metrics = vec![
            metric("A", "Average", &["Average", "Total"]),
            metric("B", "Total", &["Average", "Total"]),
            metric("C", "Maximum", &[]),
            metric("D", "Average", &["Average"]),
        ];
        let names_of = |calls: Vec<Vec<SelectedMetric>>| -> Vec<Vec<String>> {
            calls
                .iter()
                .map(|call| call.iter().map(|metric| metric.name.clone()).collect())
                .collect()
        };
        assert_eq!(
            names_of(partition_calls(&metrics, &HashSet::new())),
            vec![vec!["A", "D"], vec!["B"], vec!["C"]]
        );
        // B asked with its own aggregation alone keeps A from sharing a call with it.
        let metrics = vec![
            metric("A", "Average", &["Average", "Total"]),
            metric("B", "Total", &["Average", "Total"]),
        ];
        assert_eq!(
            names_of(partition_calls(&metrics, &HashSet::new())),
            vec![vec!["A", "B"]]
        );
        assert_eq!(
            names_of(partition_calls(&metrics, &HashSet::from(["b".to_string()]))),
            vec![vec!["A"], vec!["B"]]
        );
    }

    #[tokio::test]
    async fn a_place_runs_its_limit_at_once_and_half_as_many_once_busy() {
        let limiter = KeyedLimiter::new(4);
        assert_eq!(limiter.limit("a"), 4);
        limiter.slow_down("a");
        assert_eq!(limiter.limit("a"), 2);
        limiter.slow_down("a");
        limiter.slow_down("a");
        assert_eq!(limiter.limit("a"), 1);
        assert_eq!(limiter.limit("b"), 4);
        let running = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let work = || async {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            tokio::task::yield_now().await;
            running.fetch_sub(1, Ordering::SeqCst);
        };
        futures::future::join_all((0..5).map(|_| limiter.run("a", work()))).await;
        assert_eq!(most.load(Ordering::SeqCst), 1);
        most.store(0, Ordering::SeqCst);
        futures::future::join_all((0..8).map(|_| limiter.run("b", work()))).await;
        assert_eq!(most.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn unresolved_batch_and_single_errors_budget_cut_short_and_aggregation_fallback_work() {
        // 1. Batch refusal naming one unresolved resource marks that one unsupported & retries the other singly
        let api = FakeApi::default();
        let p_a = place("a", "westeurope");
        let p_b = place("b", "westeurope");
        *api.refuse_batches.lock() = Some(CloudError::from_status(
            format!(
                "The request includes a resource that could not be resolved: {}",
                p_a.arm_id
            ),
            400,
            String::new(),
        ));
        let budget1 = budget();
        let reader = MetricReader::new(&api, &budget1, &always);
        let cpu = metric("Percentage CPU", "Average", &["Average", "Maximum"]);
        let requests = vec![
            request(p_a.clone(), vec![cpu.clone()]),
            request(p_b.clone(), vec![cpu.clone()]),
        ];
        let res = settled(reader.read(&requests, true).await);
        assert!(res.batch_refusals.is_empty());
        assert_eq!(res.reads[0].not_read.len(), 1);
        assert_eq!(res.reads[0].not_read[0].kind, NotReadKind::Unsupported);
        assert_eq!(res.reads[1].answered_calls, 1);

        // 2. Multi-aggregation unsupported failure retries metric with its own aggregation alone
        let api2 = FakeApi::default();
        api2.metric_failures.lock().insert(
            "TotalMem".to_string(),
            (
                MetricFailure {
                    metric_name: "TotalMem".into(),
                    code: "BadRequest".into(),
                    message: "Unsupported aggregation type for metric.".into(),
                },
                1,
            ),
        );
        let budget2 = budget();
        let reader2 = MetricReader::new(&api2, &budget2, &always);
        let m1 = metric("AvgCpu", "Average", &["Average", "Total"]);
        let m2 = metric("TotalMem", "Total", &["Average", "Total"]);
        let res2 = settled(
            reader2
                .read(&[request(place("solo", "global"), vec![m1, m2])], false)
                .await,
        );
        assert_eq!(res2.reads[0].read.len(), 2);

        // 3. Batch sign-in auth error falls back to reading resources singly
        let api4 = FakeApi::default();
        *api4.refuse_sign_in.lock() = true;
        let budget4 = budget();
        let reader4 = MetricReader::new(&api4, &budget4, &always);
        let res4 = settled(
            reader4
                .read(
                    &[
                        request(place("x1", "westeurope"), vec![cpu.clone()]),
                        request(place("x2", "westeurope"), vec![cpu]),
                    ],
                    true,
                )
                .await,
        );
        assert_eq!(res4.reads.len(), 2);
        assert!(api4.batches.lock().is_empty());

        // 4. Batch answer leaving a resource out, unnamed unresolved batch failure, and retryable failure
        #[derive(Default)]
        struct EdgeApi {
            singles: Mutex<Vec<String>>,
            fail_retryable_once: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl MetricsApi for EdgeApi {
            fn can_batch_metrics(&self, _region: &str) -> bool {
                true
            }
            async fn sign_in_for_batches(&self) -> Result<(), CloudError> {
                Ok(())
            }
            async fn get_metrics(
                &self,
                resource_id: &str,
                _group: &CallGroup,
                metrics: &[SelectedMetric],
            ) -> Result<MetricsAnswer, CallFailure> {
                self.singles.lock().push(short_name(resource_id));
                if short_name(resource_id) == "r-retry"
                    && self.fail_retryable_once.fetch_add(1, Ordering::SeqCst) == 0
                {
                    let mut failures = Vec::new();
                    for m in metrics {
                        failures.push(MetricFailure {
                            metric_name: m.name.clone(),
                            code: "InternalServerError".into(),
                            message: "Temporary service error".into(),
                        });
                    }
                    return Ok(MetricsAnswer {
                        series: Vec::new(),
                        failures,
                        capped: Vec::new(),
                    });
                }
                Ok(answer_of(metrics, &HashMap::new()))
            }
            async fn get_metrics_batch(
                &self,
                _place: &MetricPlace,
                resource_ids: &[String],
                _group: &CallGroup,
                metrics: &[SelectedMetric],
            ) -> Result<HashMap<String, MetricsAnswer>, CallFailure> {
                // Deliberately omit the first resource ("r-omit"), and return an unnamed unresolved failure for "r-unres"
                let mut out = HashMap::new();
                for id in resource_ids {
                    let s = short_name(id);
                    if s == "r-omit" {
                        continue;
                    }
                    if s == "r-unres" {
                        out.insert(
                            id.to_lowercase(),
                            MetricsAnswer {
                                series: Vec::new(),
                                failures: vec![MetricFailure {
                                    metric_name: metrics[0].name.clone(),
                                    code: "ResourceNotFound".into(),
                                    message: "The resource could not be resolved.".into(),
                                }],
                                capped: Vec::new(),
                            },
                        );
                        continue;
                    }
                    out.insert(id.to_lowercase(), answer_of(metrics, &HashMap::new()));
                }
                Ok(out)
            }
        }

        let edge_api = EdgeApi::default();
        let budget5 = budget();
        let reader5 = MetricReader::new(&edge_api, &budget5, &always);
        let m_cpu = metric("Percentage CPU", "Average", &[]);
        let res5 = settled(
            reader5
                .read(
                    &[
                        request(place("r-omit", "westeurope"), vec![m_cpu.clone()]),
                        request(place("r-unres", "westeurope"), vec![m_cpu.clone()]),
                        request(place("r-retry", "global"), vec![m_cpu.clone()]),
                    ],
                    true,
                )
                .await,
        );
        assert!(format!("{reader5:?}").contains("MetricReader"));
        assert_eq!(res5.reads.len(), 3);
        assert!(edge_api.singles.lock().contains(&"r-omit".to_string()));
        assert!(edge_api.singles.lock().contains(&"r-unres".to_string()));
        assert!(edge_api.singles.lock().contains(&"r-retry".to_string()));

        // Extra edge coverage: single-call refusal, unresolved, auth failure, multi-agg unsupported retry,
        // and tight deadline forcing give_up(busy) & give_up(non-busy)
        #[derive(Default)]
        struct FailureEdgeApi;
        #[async_trait::async_trait]
        impl MetricsApi for FailureEdgeApi {
            fn can_batch_metrics(&self, region: &str) -> bool {
                region != "global"
            }
            async fn sign_in_for_batches(&self) -> Result<(), CloudError> {
                Ok(())
            }
            async fn get_metrics(
                &self,
                resource_id: &str,
                _group: &CallGroup,
                metrics: &[SelectedMetric],
            ) -> Result<MetricsAnswer, CallFailure> {
                let name = short_name(resource_id);
                if name == "r-refuse" {
                    return Err(CallFailure::Failed {
                        error: CloudError::from_status(
                            "metrics unsupported",
                            400,
                            r#"{"code":"BadRequest","message":"Failed to find metric configuration for provider."}"#.into(),
                        ),
                        retry_after_ms: None,
                    });
                }
                if name == "r-unres-single" {
                    return Err(CallFailure::Failed {
                        error: CloudError::from_status(
                            "not found",
                            404,
                            r#"{"code":"ResourceNotFound","message":"The resource could not be found."}"#.into(),
                        ),
                        retry_after_ms: None,
                    });
                }
                if name == "r-auth" {
                    return Err(CallFailure::Failed {
                        error: CloudError {
                            message: "expired token".into(),
                            kind: FailureKind::Authentication,
                            status: Some(401),
                            body: String::new(),
                        },
                        retry_after_ms: None,
                    });
                }
                if name == "r-busy-drop" {
                    return Err(CallFailure::Failed {
                        error: CloudError::from_status("busy", 429, "TooManyRequests".into()),
                        retry_after_ms: None,
                    });
                }
                if name == "r-multi-agg" {
                    return Ok(MetricsAnswer {
                        series: Vec::new(),
                        failures: metrics
                            .iter()
                            .map(|m| MetricFailure {
                                metric_name: m.name.clone(),
                                code: "UnsupportedMetric".into(),
                                message: "Metric not supported".into(),
                            })
                            .collect(),
                        capped: Vec::new(),
                    });
                }
                Ok(answer_of(metrics, &HashMap::new()))
            }
            async fn get_metrics_batch(
                &self,
                _place: &MetricPlace,
                resource_ids: &[String],
                _group: &CallGroup,
                metrics: &[SelectedMetric],
            ) -> Result<HashMap<String, MetricsAnswer>, CallFailure> {
                let mut out = HashMap::new();
                for id in resource_ids {
                    let name = short_name(id);
                    if name == "r-batch-omit" {
                        continue;
                    }
                    if name == "r-batch-unres-named" {
                        out.insert(
                            id.to_lowercase(),
                            MetricsAnswer {
                                series: Vec::new(),
                                failures: vec![MetricFailure {
                                    metric_name: metrics[0].name.clone(),
                                    code: "ResourceNotFound".into(),
                                    message: format!(
                                        "Resource {} could not be resolved.",
                                        id.to_lowercase()
                                    ),
                                }],
                                capped: Vec::new(),
                            },
                        );
                        continue;
                    }
                    out.insert(
                        id.to_lowercase(),
                        MetricsAnswer {
                            series: Vec::new(),
                            failures: vec![MetricFailure {
                                metric_name: metrics[0].name.clone(),
                                code: "ResourceNotFound".into(),
                                message: "The resource could not be resolved.".into(),
                            }],
                            capped: Vec::new(),
                        },
                    );
                }
                Ok(out)
            }
        }
        let fail_api = FailureEdgeApi;
        let never_batch = |_: &MetricPlace| false;
        let always_batch = |_: &MetricPlace| true;
        let budget_batch = budget();
        let reader_batch = MetricReader::new(&fail_api, &budget_batch, &always_batch);
        let res_batch = settled(
            reader_batch
                .read(
                    &[
                        request(place("r-batch-omit", "eastus"), vec![m_cpu.clone()]),
                        request(place("r-batch-unres-named", "eastus"), vec![m_cpu.clone()]),
                        request(place("r-batch-unres-other", "eastus"), vec![m_cpu.clone()]),
                    ],
                    true,
                )
                .await,
        );
        assert_eq!(res_batch.reads.len(), 3);
        assert!(!res_batch.reads[1].not_read.is_empty());

        let budget6 = budget();
        let reader6 = MetricReader::new(&fail_api, &budget6, &never_batch);
        let m_total = metric("Network In Total", "Total", &[]);
        let res6 = reader6
            .read(
                &[
                    request(place("r-refuse", "global"), vec![m_cpu.clone()]),
                    request(place("r-unres-single", "global"), vec![m_cpu.clone()]),
                    request(place("r-auth", "global"), vec![m_cpu.clone()]),
                    request(place("r-multi-agg", "global"), vec![m_cpu.clone(), m_total]),
                ],
                false,
            )
            .await;
        assert!(res6.is_err());

        let res6_ok = settled(
            reader6
                .read(
                    &[
                        request(place("r-refuse", "global"), vec![m_cpu.clone()]),
                        request(place("r-unres-single", "global"), vec![m_cpu.clone()]),
                        request(
                            place("r-multi-agg", "global"),
                            vec![m_cpu.clone(), metric("Network Out Total", "Total", &[])],
                        ),
                    ],
                    false,
                )
                .await,
        );
        assert!(res6_ok.reads[0].refusal.is_some());
        assert!(!res6_ok.reads[1].not_read.is_empty());

        // Tiny duration (1ms) triggers !self.can_wait(wait) -> give_up on busy piece!
        let short_budget = ReadBudget::new(20, Duration::from_millis(1));
        let reader7 = MetricReader::new(&fail_api, &short_budget, &never_batch);
        let res7 = settled(
            reader7
                .read(
                    &[request(place("r-busy-drop", "global"), vec![m_cpu.clone()])],
                    false,
                )
                .await,
        );
        assert!(!res7.reads[0].not_read.is_empty());

        // Last round batch unresolved failure records NotReadKind::Failed when no rounds remain
        let mut tiny_pieces = vec![Piece {
            index: 0,
            group: group(vec![m_cpu]),
            is_single: false,
            is_busy: false,
            own_aggregation_only: HashSet::new(),
            last_failure: HashMap::new(),
        }];
        let mut fake_res = ReadResult {
            reads: vec![ResourceRead::of(place("r-giveup", "westeurope"))],
            ..ReadResult::default()
        };
        give_up(&mut fake_res, &tiny_pieces);
        assert_eq!(fake_res.reads[0].not_read[0].kind, NotReadKind::Failed);
        tiny_pieces[0].is_busy = true;
        give_up(&mut fake_res, &tiny_pieces);
        assert_eq!(fake_res.reads[0].not_read[1].kind, NotReadKind::Throttled);
    }
}
