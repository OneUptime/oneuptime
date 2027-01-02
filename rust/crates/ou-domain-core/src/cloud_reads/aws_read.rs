//! Amazon Web Services: one AWS account, read from CloudWatch (Node's
//! `AwsCloudConnector.readOneAccount`).
//!
//! Signs in as the connection says (a role it assumes with the project's external id, or an
//! access key), then:
//!
//! 1. Sweeps for where resources are: every Region once a day when the connection names none,
//!    else the Regions in use (or the ones it names) every hour, asking each namespace the
//!    read reads ([`aws_catalog`]) whether its first key metric (or one of its probe metrics)
//!    reported in the last three hours - one ListMetrics page per Region and namespace. A
//!    Region that answers as an unknown credential (not opted in) or cannot be reached is
//!    skipped after one call. A Region is in use while something in it reports, and while the
//!    connection still holds resources in it ([`held_regions`]).
//! 2. For every Region and namespace in use: lists each key metric's series, finds the
//!    resource each series is about (the ingest's own resolver, [`resolve_series`]), and keeps
//!    per resource
//!    the series with the fewest dimensions - the resource's own aggregate, not its per-target
//!    or per-zone splits.
//! 3. Reads those series' values since the last read (GetMetricData, one statistic each, 500 a
//!    call), each period from its own cursor ([`windows`]), and builds the export the
//!    CloudWatch receivers send ([`payload`]). A window moves on only when every Region was
//!    read, so nothing is written twice.
//! 4. Names resources CloudWatch knows by an id (an EC2 instance, a volume) by their Name tag,
//!    every hour.
//!
//! A resource is found once it reports a key metric: AWS has no free call that lists
//! everything an account holds.
//!
//! A connection that reads an AWS Organization reads each of its accounts this way, through
//! the role of the same name in it ([`read_aws`], Node's `readOrganization`).
//!
//! The metrics people added to the reads ride in the same calls ([`super::aws_added`]): a
//! type's is listed like the namespace's key metrics, a resource's own is read on the series its
//! listing found, one split by a dimension reads a series per value, and each addition's unit is
//! learned in the call that reads it.
//!
//! While an account's Firehose metric stream delivers a namespace (`aws_stream_coverage`), the
//! read leaves the key metrics its stack carries to the stream (reading health/headline metrics
//! from CloudWatch only when the stream's `CloudStreamReadings` are not fresh, and saying so),
//! and skips added metrics in namespaces streamed whole (`everyMetric: true`).

use super::aws_added::{
    added_key_metric, is_unit_probe_result, own_dimensions, pick_split_series, plan_unit_probes,
    read_unit_probe, read_units, resource_additions_to_read, type_additions_of_namespace,
    unit_probe_queries, units_json, UnitProbe, UnitProbeAddition, UnitState,
    AWS_UNIT_PROBES_PER_READ,
};
use super::aws_catalog::{self, AwsKeyMetric, AwsNamespaceKeyMetrics};
use super::aws_cloudwatch::{
    CloudWatch, Dimension, ListedMetric, MetricQuery, MetricResult, MAX_QUERIES_PER_CALL,
};
use super::aws_inventory::{active_regions, HELD_REGIONS};
use super::payload::{
    connection_resource_attributes, count_points, kvlist_attribute, metrics_payloads,
    string_attribute, CloudMetric, CloudMetricDatapointSet, CloudMetricGroup, CloudMetricPoint,
    MetricsPayload, OtlpAttribute,
};
use super::resource_sync::HeldRow;
use super::windows::{metric_window, metric_window_policy, AWS_METRIC_DELAY_MS};
use crate::cloud_connections::CloudAddedMetric;
use crate::cloud_costs::aws::{
    array_of, is_organization, organization_accounts, organization_listing_due,
    refresh_organization_accounts, send_json, sts_region, text_of, JsonCall,
};
use crate::cloud_costs::records::{
    order_least_recently_read, organization_limit_warning, ReadBudget, ReadError,
};
use crate::cloud_savings::aws::{caller_identity, role_for_account, sign_in, AwsKeys};
use crate::cloud_savings::cloud::{split_list, CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use ou_telemetry::aws_stream_stack::{
    is_aws_key_metric_left_to_stream, is_aws_namespace_streamed_whole, AwsStreamCoverage,
};
use ou_telemetry::cloud_health_catalog::is_reading_of_type;
use ou_telemetry::cloud_stream_readings::streamed_reading_source;
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Cloud API calls one read makes at most (`CLOUD_READ_MAX_REQUESTS`).
pub const CLOUD_READ_MAX_REQUESTS: u32 = 3000;
/// How long one read takes at most (`CLOUD_READ_MAX_DURATION_MS`).
pub const CLOUD_READ_MAX_DURATION: std::time::Duration = std::time::Duration::from_secs(6 * 60);

/// Regions or Region-namespace pairs asked at once.
pub(super) const CONCURRENCY: usize = 8;
/// A Region's other namespaces asked at once, once it answered.
const NAMESPACE_CONCURRENCY: usize = 4;

/// What a read says when it stopped at its limit.
pub const BUDGET_SPENT_WARNING: &str = "This read stopped at its limit and carries on within a minute. Name fewer Regions to read the account in one go.";

/// The most warnings an organization's read keeps, of all its accounts'.
const ORGANIZATION_MAX_WARNINGS: usize = 50;

/// What a read says when the role may not read the resources' names.
pub const NAME_TAGS_REFUSED_WARNING: &str = "Resources keep their ids as names: the role or user may not call tag:GetResources. Run the setup command again to allow it.";

/// A resource a read found, and the name its cloud gives it (`CloudDiscoveredResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredResource {
    /// The resource, as its metrics are filed.
    pub resource: MonitoredResource,
    /// What its cloud calls it, when that is not what its metrics say (an EC2 instance's Name
    /// tag).
    pub display_name: Option<String>,
}

/// What one read of a connection found (`CloudReadResult`).
#[derive(Debug, Clone, Default)]
pub struct CloudReadResult {
    /// The accounts it read.
    pub accounts: Vec<String>,
    /// Those of them that answered: the read can tell nothing of the others.
    pub accounts_read: Vec<String>,
    /// The resources it found, each once.
    pub resources: Vec<DiscoveredResource>,
    /// The accounts it listed in full: what they no longer have is gone. None for AWS, whose
    /// resources are found from their metrics.
    pub completely_listed_accounts: Vec<String>,
    /// The metrics it read, as ingest request bodies.
    pub payloads: Vec<MetricsPayload>,
    /// The datapoints in them.
    pub points_written: usize,
    /// The row identifiers of the resources it wrote datapoints of: they are seen.
    pub reported: HashSet<String>,
    /// The cloud API calls it made.
    pub request_count: u32,
    /// What it could not do.
    pub warnings: Vec<String>,
    /// Whether it read everything it set out to: one that stopped at its limit carries on
    /// within a minute.
    pub complete: bool,
    /// Where it got to, kept on the connection for the next read.
    pub next_state: Map<String, Value>,
}

/// What a read of one AWS account is asked with.
#[derive(Debug, Clone, Copy)]
pub struct AwsReadAsk<'a> {
    /// Where the connection holds resources, from [`held_regions`].
    pub held_regions: &'a HeldRegions,
    /// The clouds' clients and endpoints.
    pub clouds: &'a Clouds,
    /// The connection's decrypted settings.
    pub settings: &'a ConnectionSettings,
    /// Where the last read got to (`pullState`).
    pub state: &'a Map<String, Value>,
    /// The connection's telemetry service, the `service.name` of what it writes.
    pub service_name: &'a str,
    /// The connection's id, on every resource it writes.
    pub connection_id: &'a str,
    /// The read's time: its windows and cursors are reckoned from it.
    pub now: DateTime<Utc>,
    /// What the read may take.
    pub budget: &'a ReadBudget,
    /// What people added to the reads, beyond the key metrics (`CloudConnection.addedMetrics`).
    pub added_metrics: &'a [CloudAddedMetric],
    /// Active AWS Firehose stream coverage for this connection (`awsStreamCoverage`), if any.
    pub aws_stream_coverage: Option<&'a AwsStreamCoverage>,
    /// Lowercase `"{account}|{region}"` sources whose `CloudStreamReadings` are fresh
    /// (`awsStreamedReadingSources`), when loaded for a streaming AWS connection.
    pub aws_streamed_reading_sources: Option<&'a HashSet<String>>,
}

/// The Regions of each account, by its id, in which its connection holds resources.
pub type HeldRegions = HashMap<String, BTreeSet<String>>;

/// The Regions the connection's live resources are in: those of AWS alone, whatever else a
/// resource says.
pub fn held_regions(linked: &[HeldRow]) -> HeldRegions {
    let mut held = HeldRegions::new();
    for row in linked {
        let region = row.cloud_region.to_lowercase();
        if aws_catalog::ALL_COMMERCIAL_REGIONS.contains(&region.as_str()) {
            let regions = held.entry(row.cloud_account_id.clone()).or_default();
            regions.insert(region);
        }
    }
    held
}

/// One series a read reads: the listed series, its key metric, and its resource.
#[derive(Debug, Clone)]
struct Series {
    metric: ListedMetric,
    key_metric: AwsKeyMetric,
    resource: MonitoredResource,
    /// The addition it is of (`CloudAddedMetrics`), by its key: what its unit is learned and
    /// kept by. None for a key metric.
    added_key: Option<String>,
}

/// What one metric a namespace's listing reads: a key metric, or a type's addition - only of
/// its type's resources, and split by its dimension where it is.
struct ToList {
    key_metric: AwsKeyMetric,
    added_for_type: Option<String>,
    split_by: Option<String>,
    added_key: Option<String>,
}

/// Per resource, a split addition's series, picked once all are listed.
struct SplitListing {
    resource: MonitoredResource,
    key_metric: AwsKeyMetric,
    own: Vec<Dimension>,
    split_by: String,
    listed: Vec<ListedMetric>,
    added_key: Option<String>,
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn state_text(state: &Map<String, Value>, key: &str) -> Option<String> {
    state.get(key).and_then(Value::as_str).map(str::to_string)
}

fn state_strings(state: &Map<String, Value>, key: &str) -> Vec<String> {
    array_of(state.get(key))
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether `iso` is older than `age` at `now`, or no time at all (`isOlderThan`).
fn is_older_than(iso: Option<&str>, age: Duration, now: DateTime<Utc>) -> bool {
    iso.and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .is_none_or(|time| now - time.with_timezone(&Utc) >= age)
}

fn pair_key(region: &str, namespace: &str) -> String {
    format!("{region}|{namespace}")
}

pub(super) fn read_pair(key: &str) -> Option<(&str, &str)> {
    let index = key.find('|')?;
    (index > 0).then(|| (&key[..index], &key[index + 1..]))
}

/// The Regions the connection names, lower-cased; none means every Region, swept daily
/// (`getConfiguredRegions`).
pub fn configured_regions(settings: &ConnectionSettings) -> Vec<String> {
    split_list(&settings.config_text("regions"))
        .into_iter()
        .map(|region| region.to_lowercase())
        .collect()
}

/// The namespaces read in a Region: all of them but those bound to another (`namespacesFor`).
pub(super) fn namespaces_for(region: &str) -> Vec<&'static AwsNamespaceKeyMetrics> {
    aws_catalog::key_metrics()
        .iter()
        .filter(|entry| {
            entry
                .only_region
                .as_deref()
                .is_none_or(|only| only == region)
        })
        .collect()
}

fn dimensions_of(metric: &ListedMetric) -> BTreeMap<String, String> {
    metric
        .dimensions
        .iter()
        .map(|dimension| (dimension.name.clone(), dimension.value.clone()))
        .collect()
}

/// The resource a series of a read is about, as the metrics ingest files its datapoints: its
/// resolver run on the row it will store (`resolveCloudResourceOf`) - the namespace and the
/// dimensions on the datapoint, the account and the Region on the resource. So the resources a
/// read keeps are exactly the ones its metrics land on.
pub fn resolve_series(
    metric: &ListedMetric,
    account_id: &str,
    region: &str,
) -> Option<MonitoredResource> {
    let mut attributes: BTreeMap<String, String> = BTreeMap::new();
    attributes.insert("Namespace".to_string(), metric.namespace.clone());
    attributes.insert("MetricName".to_string(), metric.metric_name.clone());
    for dimension in &metric.dimensions {
        attributes.insert(
            format!("Dimensions.{}", dimension.name),
            dimension.value.clone(),
        );
    }
    attributes.insert("resource.cloud.provider".to_string(), "aws".to_string());
    attributes.insert(
        "resource.cloud.account.id".to_string(),
        account_id.to_string(),
    );
    attributes.insert("resource.cloud.region".to_string(), region.to_string());
    MonitoredResource::of(
        &aws_catalog::stored_metric_name(&metric.namespace, &metric.metric_name),
        &attributes,
    )
}

/// Whether an error ends the sweep: a spent budget, or a refused permission, which is the same
/// in every Region.
fn is_stopping(error: &ReadError) -> bool {
    match error {
        ReadError::BudgetSpent => true,
        ReadError::Cloud(error) => error.kind == FailureKind::Permission,
    }
}

/// A refused credential or permission: the read fails, as Node's did.
fn refused(error: &ReadError) -> Option<CloudError> {
    match error {
        ReadError::Cloud(error)
            if matches!(
                error.kind,
                FailureKind::Permission | FailureKind::Authentication
            ) =>
        {
            Some(error.clone())
        }
        _ => None,
    }
}

/// Whether AWS answered that the Region is not enabled/opted in for this account
/// (`UnrecognizedClientException`, `InvalidClientTokenId`, `OptInRequired`), as opposed to a
/// transient failure (5xx, throttling, timeout).
fn is_region_not_enabled(error: &ReadError) -> bool {
    let ReadError::Cloud(error) = error else {
        return false;
    };
    if error.kind == FailureKind::Authentication {
        return true;
    }
    let body = error.body.to_ascii_lowercase();
    body.contains("optinrequired")
        || body.contains("unrecognizedclientexception")
        || body.contains("invalidclienttokenid")
}

/// What one Region's sweep found: the active pairs and any individual namespaces whose call
/// failed transiently (`#21770`).
#[derive(Debug, Default)]
struct RegionSweep {
    active_pairs: Vec<String>,
    failed_pairs: Vec<String>,
}

/// What the sweep found: the pairs with resources, the Regions that failed transiently, the
/// Regions AWS says are not enabled for the account, and any individual services whose sweep
/// call failed (`#21770`).
#[derive(Debug, Default)]
pub(super) struct Swept {
    pub(super) active_pairs: Vec<String>,
    pub(super) unreachable_regions: Vec<String>,
    pub(super) disabled_regions: Vec<String>,
    pub(super) failed_pairs: Vec<String>,
}

/// What a read, and a test, says of the Regions the connection names that it could not read.
pub(super) fn regions_not_read(regions: &[String]) -> String {
    format!(
        "Could not read {}: the Region is not enabled for the account, or could not be reached.",
        regions.join(", ")
    )
}

/// The read's calls, as one credential in one account.
pub(super) struct Reader<'a> {
    pub(super) clouds: &'a Clouds,
    pub(super) keys: &'a AwsKeys,
    pub(super) budget: &'a ReadBudget,
}

impl Reader<'_> {
    fn cloudwatch<'b>(&'b self, region: &'b str) -> CloudWatch<'b> {
        CloudWatch {
            clouds: self.clouds,
            keys: self.keys,
            region,
            budget: self.budget,
        }
    }

    /// The first page of the namespace's first key metric, or of the first of its probe metrics
    /// that is listed at all: a series of each resource that reports.
    pub(super) async fn first_listed(
        &self,
        region: &str,
        namespace: &AwsNamespaceKeyMetrics,
    ) -> Result<Vec<ListedMetric>, ReadError> {
        for metric_name in aws_catalog::probe_metric_names(namespace) {
            let listed = self
                .cloudwatch(region)
                .list_metrics(
                    &namespace.namespace,
                    Some(metric_name),
                    true,
                    namespace.is_listed_when_quiet,
                )
                .await?;
            if !listed.is_empty() {
                return Ok(listed);
            }
        }
        Ok(Vec::new())
    }

    /// Whether the namespace has a resource that reports (`hasResources`).
    async fn has_resources(
        &self,
        region: &str,
        namespace: &AwsNamespaceKeyMetrics,
    ) -> Result<bool, ReadError> {
        Ok(!self.first_listed(region, namespace).await?.is_empty())
    }

    /// Which pairs of one Region have resources, of the namespaces in `only` or of all: its
    /// first namespace alone first, then the rest. A failure of the first is the Region's; of
    /// another, that namespace's alone.
    async fn sweep_region(
        &self,
        region: &str,
        only: Option<&[&str]>,
    ) -> Result<RegionSweep, ReadError> {
        let namespaces: Vec<_> = namespaces_for(region)
            .into_iter()
            .filter(|entry| only.is_none_or(|only| only.contains(&entry.namespace.as_str())))
            .collect();
        let Some((first, rest)) = namespaces.split_first() else {
            return Ok(RegionSweep::default());
        };
        let mut swept = RegionSweep::default();
        if self.has_resources(region, first).await? {
            swept.active_pairs.push(pair_key(region, &first.namespace));
        }
        let asks: Vec<_> = rest
            .iter()
            .map(|namespace| self.has_resources(region, namespace))
            .collect();
        let outcomes: Vec<Result<bool, ReadError>> = stream::iter(asks)
            .buffered(NAMESPACE_CONCURRENCY)
            .collect()
            .await;
        for (namespace, outcome) in rest.iter().zip(outcomes) {
            match outcome {
                Ok(true) => swept
                    .active_pairs
                    .push(pair_key(region, &namespace.namespace)),
                Ok(false) => {}
                Err(error) if is_stopping(&error) => return Err(error),
                Err(_) => swept
                    .failed_pairs
                    .push(pair_key(region, &namespace.namespace)),
            }
        }
        Ok(swept)
    }

    /// Which Region-namespace pairs have resources (`sweep`). A refused permission ends the
    /// sweep, and so does a spent budget; when not one Region answered, its error is the
    /// read's.
    pub(super) async fn sweep(&self, regions: &[String]) -> Result<Swept, ReadError> {
        self.sweep_of(regions, None).await
    }

    /// The same, of the namespaces in `only` alone when it names some.
    pub(super) async fn sweep_of(
        &self,
        regions: &[String],
        only: Option<&[&str]>,
    ) -> Result<Swept, ReadError> {
        let asks: Vec<_> = regions
            .iter()
            .map(|region| self.sweep_region(region, only))
            .collect();
        let outcomes: Vec<Result<RegionSweep, ReadError>> =
            stream::iter(asks).buffered(CONCURRENCY).collect().await;
        let mut swept = Swept::default();
        let mut reached = 0usize;
        let mut first_error: Option<ReadError> = None;
        for (region, outcome) in regions.iter().zip(outcomes) {
            match outcome {
                Ok(region_swept) => {
                    reached += 1;
                    swept.active_pairs.extend(region_swept.active_pairs);
                    swept.failed_pairs.extend(region_swept.failed_pairs);
                }
                Err(error) if is_stopping(&error) => return Err(error),
                Err(error) => {
                    if is_region_not_enabled(&error) {
                        swept.disabled_regions.push(region.clone());
                    } else {
                        swept.unreachable_regions.push(region.clone());
                    }
                    first_error.get_or_insert(error);
                }
            }
        }
        if reached == 0 {
            if let Some(error) = first_error {
                return Err(error);
            }
        }
        Ok(swept)
    }

    /// Every series of the key metrics of one Region and namespace, with the resource it is
    /// about; per resource and metric only the series with the fewest dimensions (several when
    /// they tie: an ElastiCache cluster's nodes) (`listSeries`). The namespace's type-wide
    /// additions (`additions`) are listed like its key metrics, each kept for the resources of
    /// its type; one split by a dimension keeps its series of each value.
    async fn list_series(
        &self,
        region: &str,
        namespace: &'static AwsNamespaceKeyMetrics,
        account_id: &str,
        additions: &[CloudAddedMetric],
        units: &BTreeMap<String, UnitState>,
    ) -> Result<Vec<Series>, ReadError> {
        let to_list: Vec<ToList> = namespace
            .metrics
            .iter()
            .map(|key_metric| ToList {
                key_metric: key_metric.clone(),
                added_for_type: None,
                split_by: None,
                added_key: None,
            })
            .chain(additions.iter().map(|added| {
                ToList {
                    key_metric: added_key_metric(
                        added,
                        units
                            .get(&added.key)
                            .and_then(|state| state.unit.as_deref()),
                    ),
                    added_for_type: Some(added.resource_type.to_lowercase()),
                    split_by: added.split_by.clone(),
                    added_key: Some(added.key.clone()),
                }
            }))
            .collect();
        let mut order: Vec<String> = Vec::new();
        let mut kept: HashMap<String, Vec<Series>> = HashMap::new();
        let mut split_order: Vec<String> = Vec::new();
        let mut splits: HashMap<String, SplitListing> = HashMap::new();
        for item in to_list {
            let listed = self
                .cloudwatch(region)
                .list_metrics(
                    &namespace.namespace,
                    Some(&item.key_metric.metric_name),
                    false,
                    namespace.is_listed_when_quiet,
                )
                .await?;
            for metric in listed {
                if !aws_catalog::is_key_metric_series(&item.key_metric, &dimensions_of(&metric)) {
                    continue;
                }
                if let Some(split_by) = &item.split_by {
                    // A split's series is one of the resource's own with the split one more: it
                    // is the resource the series without it is about, and its own series is the
                    // one of fewest dimensions.
                    let own: Vec<Dimension> = metric
                        .dimensions
                        .iter()
                        .filter(|dimension| dimension.name != *split_by)
                        .cloned()
                        .collect();
                    if own.len() == metric.dimensions.len() || own.is_empty() {
                        continue;
                    }
                    let Some(resource) = resolve_series(
                        &ListedMetric {
                            dimensions: own.clone(),
                            ..metric.clone()
                        },
                        account_id,
                        region,
                    ) else {
                        continue;
                    };
                    if item.added_for_type.as_deref()
                        != Some(resource.resource_type.to_lowercase().as_str())
                    {
                        continue;
                    }
                    let key = format!("{}|{}", resource.identifier(), item.key_metric.metric_name);
                    match splits.get_mut(&key) {
                        Some(known) if own.len() == known.own.len() => known.listed.push(metric),
                        Some(known) if own.len() > known.own.len() => {}
                        _ => {
                            if !splits.contains_key(&key) {
                                split_order.push(key.clone());
                            }
                            splits.insert(
                                key,
                                SplitListing {
                                    resource,
                                    key_metric: item.key_metric.clone(),
                                    own,
                                    split_by: split_by.clone(),
                                    listed: vec![metric],
                                    added_key: item.added_key.clone(),
                                },
                            );
                        }
                    }
                    continue;
                }
                let Some(resource) = resolve_series(&metric, account_id, region) else {
                    continue;
                };
                if let Some(added_for_type) = &item.added_for_type {
                    if resource.resource_type.to_lowercase() != *added_for_type {
                        continue;
                    }
                }
                let key = format!("{}|{}", resource.identifier(), item.key_metric.metric_name);
                let series = Series {
                    metric,
                    key_metric: item.key_metric.clone(),
                    resource,
                    added_key: item.added_key.clone(),
                };
                match kept.get_mut(&key) {
                    None => {
                        order.push(key.clone());
                        kept.insert(key, vec![series]);
                    }
                    Some(existing) => {
                        let fewest = existing
                            .first()
                            .map_or(usize::MAX, |first| first.metric.dimensions.len());
                        if series.metric.dimensions.len() < fewest {
                            *existing = vec![series];
                        } else if series.metric.dimensions.len() == fewest {
                            existing.push(series);
                        }
                    }
                }
            }
        }
        let mut all: Vec<Series> = order
            .into_iter()
            .filter_map(|key| kept.remove(&key))
            .flatten()
            .collect();
        for key in split_order {
            let Some(split) = splits.remove(&key) else {
                continue;
            };
            for metric in pick_split_series(&split.listed, &split.own, &split.split_by) {
                all.push(Series {
                    metric,
                    key_metric: split.key_metric.clone(),
                    resource: split.resource.clone(),
                    added_key: split.added_key.clone(),
                });
            }
        }
        Ok(all)
    }

    /// A resource's own addition split by a dimension (`listOwnSplitSeries`, #9808): its series
    /// of each value, as CloudWatch lists them now.
    async fn list_own_split_series(
        &self,
        metric: &CloudAddedMetric,
        account_id: &str,
        learned_unit: Option<&str>,
    ) -> Result<Vec<Series>, ReadError> {
        let namespace = metric.namespace.as_deref().unwrap_or("");
        let region = metric.region.as_deref().unwrap_or("");
        let own = own_dimensions(metric);
        let listed = self
            .cloudwatch(region)
            .list_metrics_on(namespace, Some(&metric.name), &own, false, false)
            .await?;
        let Some(resource) = resolve_series(
            &ListedMetric {
                namespace: namespace.to_string(),
                metric_name: metric.name.clone(),
                dimensions: own.clone(),
            },
            account_id,
            region,
        ) else {
            return Ok(Vec::new());
        };
        let split_by = metric.split_by.as_deref().unwrap_or("");
        Ok(pick_split_series(&listed, &own, split_by)
            .into_iter()
            .map(|listed| Series {
                metric: listed,
                key_metric: added_key_metric(metric, learned_unit),
                resource: resource.clone(),
                added_key: Some(metric.key.clone()),
            })
            .collect())
    }

    /// ARN -> its Name tag, for the resources of one Region that have one (`getNameTags`, the
    /// Resource Groups Tagging API's GetResources).
    async fn name_tags(&self, region: &str) -> Result<HashMap<String, String>, ReadError> {
        const TARGET: &str = "ResourceGroupsTaggingAPI_20170126.GetResources";
        const MAX_PAGES: usize = 50;
        let step = format!("resource names request in {region}");
        let mut names = HashMap::new();
        let mut token = String::new();
        for _ in 0..MAX_PAGES {
            let mut payload = json!({
                "ResourceTypeFilters": [
                    "ec2:instance",
                    "ec2:volume",
                    "ec2:natgateway",
                    "ec2:vpn-connection",
                    "ec2:transit-gateway",
                    "elasticfilesystem:file-system",
                ],
                "TagFilters": [{ "Key": "Name" }],
                "ResourcesPerPage": 100,
            });
            if let (false, Some(object)) = (token.is_empty(), payload.as_object_mut()) {
                object.insert("PaginationToken".to_string(), json!(token));
            }
            let answer = send_json(
                self.clouds,
                self.keys,
                JsonCall::v1_1("tagging", region, TARGET, &step),
                &payload,
                self.budget,
            )
            .await?;
            for mapping in array_of(answer.get("ResourceTagMappingList")) {
                let arn = text_of(mapping.get("ResourceARN"));
                for tag in array_of(mapping.get("Tags")) {
                    if text_of(tag.get("Key")) == "Name" {
                        let value = text_of(tag.get("Value"));
                        if !arn.is_empty() && !value.is_empty() {
                            names.insert(arn.to_lowercase(), value);
                        }
                    }
                }
            }
            let next = text_of(answer.get("PaginationToken"));
            if next.is_empty() || next == token {
                break;
            }
            token = next;
        }
        Ok(names)
    }
}

/// The additions one GetMetricData call reads, as a unit probe asks them
/// (`getAwsUnitProbeAdditions`): each series of one, by its key and query, with the unit it is
/// believed to have without a probe - kept with it, else documented.
fn unit_probe_additions(series: &[&Series]) -> Vec<UnitProbeAddition> {
    series
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let key = item.added_key.clone()?;
            Some(UnitProbeAddition {
                key,
                query_id: format!("q{index}"),
                believed_unit: item.key_metric.unit.clone(),
                namespace: item.metric.namespace.clone(),
                metric_name: item.metric.metric_name.clone(),
                dimensions: item.metric.dimensions.clone(),
            })
        })
        .collect()
}

/// The groups a read's points are written in: one OTel resource per account and Region.
#[derive(Debug, Default)]
struct Groups {
    order: Vec<String>,
    groups: HashMap<String, CloudMetricGroup>,
}

/// The resource attributes of a read's export (`resourceAttributes`).
fn resource_attributes(
    service_name: &str,
    connection_id: &str,
    account_id: &str,
    region: &str,
) -> Vec<OtlpAttribute> {
    let mut attributes = connection_resource_attributes(service_name, connection_id, "aws");
    attributes.push(string_attribute("cloud.account.id", account_id));
    attributes.push(string_attribute("cloud.region", region));
    attributes
}

/// Namespace, MetricName and the Dimensions kvlist, as the receivers write them
/// (`datapointAttributes`).
fn datapoint_attributes(metric: &ListedMetric) -> Vec<OtlpAttribute> {
    vec![
        string_attribute("Namespace", &metric.namespace),
        string_attribute("MetricName", &metric.metric_name),
        kvlist_attribute(
            "Dimensions",
            &metric
                .dimensions
                .iter()
                .map(|dimension| string_attribute(&dimension.name, &dimension.value))
                .collect::<Vec<_>>(),
        ),
    ]
}

impl Groups {
    /// A series' points, in its account and Region's group (`addToGroup`).
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        service_name: &str,
        connection_id: &str,
        account_id: &str,
        region: &str,
        series: &Series,
        points: Vec<CloudMetricPoint>,
    ) {
        let key = format!("{account_id}|{region}");
        let group = self.groups.entry(key.clone()).or_insert_with(|| {
            self.order.push(key.clone());
            CloudMetricGroup {
                resource_attributes: resource_attributes(
                    service_name,
                    connection_id,
                    account_id,
                    region,
                ),
                metrics: Vec::new(),
            }
        });
        let name =
            aws_catalog::stored_metric_name(&series.metric.namespace, &series.metric.metric_name);
        let index = match group.metrics.iter().position(|metric| metric.name == name) {
            Some(index) => index,
            None => {
                group.metrics.push(CloudMetric {
                    name,
                    unit: series.key_metric.unit.clone(),
                    datapoint_sets: Vec::new(),
                });
                group.metrics.len() - 1
            }
        };
        if let Some(metric) = group.metrics.get_mut(index) {
            metric.datapoint_sets.push(CloudMetricDatapointSet {
                attributes: datapoint_attributes(&series.metric),
                points,
            });
        }
    }

    fn into_groups(mut self) -> Vec<CloudMetricGroup> {
        self.order
            .iter()
            .filter_map(|key| self.groups.remove(key))
            .collect()
    }
}

/// Filters `series` to those `GetMetricData` must still read (`getAwsSeriesToRead`): skips key
/// metrics left to an active AWS stream unless the metric is a resource health/headline reading
/// whose account and Region have no fresh `CloudStreamReadings`.
fn get_aws_series_to_read<'a>(
    series: &'a [Series],
    account_id: &str,
    coverage: Option<&AwsStreamCoverage>,
    streamed_reading_sources: Option<&HashSet<String>>,
) -> Vec<&'a Series> {
    let Some(coverage) = coverage.filter(|cov| !cov.is_empty()) else {
        return series.iter().collect();
    };
    series
        .iter()
        .filter(|entry| {
            if !is_aws_key_metric_left_to_stream(
                coverage,
                account_id,
                &entry.resource.region,
                &entry.metric.namespace,
                &entry.key_metric,
            ) {
                return true;
            }
            let stored_name =
                aws_catalog::stored_metric_name(&entry.metric.namespace, &entry.metric.metric_name);
            is_reading_of_type("aws", &entry.resource.resource_type, &stored_name)
                && !streamed_reading_sources.is_some_and(|fresh| {
                    fresh.contains(&streamed_reading_source(account_id, &entry.resource.region))
                })
        })
        .collect()
}

/// Regions whose active AWS stream carries health/headline metrics that were still read from
/// CloudWatch because their `CloudStreamReadings` were not fresh
/// (`getAwsRegionsReadForStreamedHealth`), in first-seen order.
fn get_aws_regions_read_for_streamed_health(
    series: &[Series],
    account_id: &str,
    coverage: Option<&AwsStreamCoverage>,
    streamed_reading_sources: &HashSet<String>,
) -> Vec<String> {
    let mut regions = Vec::new();
    let Some(coverage) = coverage.filter(|cov| !cov.is_empty()) else {
        return regions;
    };
    for entry in series {
        let region = &entry.resource.region;
        if regions.iter().any(|existing| existing == region) {
            continue;
        }
        let stored_name =
            aws_catalog::stored_metric_name(&entry.metric.namespace, &entry.metric.metric_name);
        if is_aws_key_metric_left_to_stream(
            coverage,
            account_id,
            region,
            &entry.metric.namespace,
            &entry.key_metric,
        ) && is_reading_of_type("aws", &entry.resource.resource_type, &stored_name)
            && !streamed_reading_sources.contains(&streamed_reading_source(account_id, region))
        {
            regions.push(region.clone());
        }
    }
    regions
}

async fn sweep_aws_active_pairs(
    reader: &Reader<'_>,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    active_pairs: &mut Vec<String>,
    warnings: &mut Vec<String>,
    inventory_due: bool,
    now: DateTime<Utc>,
) -> Result<(), CloudError> {
    let configured = configured_regions(settings);
    let is_auto = configured.is_empty();
    let full_sweep_due = is_auto
        && is_older_than(
            state_text(state, "fullSweepAt").as_deref(),
            Duration::days(1),
            now,
        );
    if !full_sweep_due && !inventory_due {
        return Ok(());
    }
    let regions: Vec<String> = if !is_auto {
        configured
    } else if full_sweep_due {
        aws_catalog::ALL_COMMERCIAL_REGIONS
            .iter()
            .map(|region| (*region).to_string())
            .collect()
    } else {
        active_regions(state)
    };
    let swept = if regions.is_empty() {
        Ok(Swept::default())
    } else {
        reader.sweep(&regions).await
    };
    match swept {
        Ok(swept) => {
            // Pairs of Regions not swept this time, Regions that failed transiently, and
            // individual services whose sweep call failed are kept as they were (`#21770`).
            // Only Regions AWS says are not enabled (or services confirmed empty) are dropped.
            let failed_pairs: HashSet<&str> =
                swept.failed_pairs.iter().map(String::as_str).collect();
            let keep_region = |region: &str| {
                !regions.iter().any(|r| r == region)
                    || swept.unreachable_regions.iter().any(|r| r == region)
            };
            active_pairs.retain(|key| {
                read_pair(key).is_none_or(|(region, _)| {
                    keep_region(region) || failed_pairs.contains(key.as_str())
                })
            });
            for pair in swept.active_pairs {
                if !active_pairs.contains(&pair) {
                    active_pairs.push(pair);
                }
            }
            let mut not_read: Vec<String> = swept.unreachable_regions.clone();
            if !is_auto {
                for region in &swept.disabled_regions {
                    if !not_read.contains(region) {
                        not_read.push(region.clone());
                    }
                }
            }
            if !not_read.is_empty() {
                warnings.push(regions_not_read(&not_read));
            }
            for pair in &swept.failed_pairs {
                if let Some((region, namespace)) = read_pair(pair) {
                    warnings.push(format!(
                        "Could not check {namespace} in {region}: kept its previous state."
                    ));
                }
            }
            if full_sweep_due {
                state.insert("fullSweepAt".to_string(), json!(iso(now)));
            }
            state.insert("inventoryAt".to_string(), json!(iso(now)));
        }
        // Out of budget: the pairs found before stay, and the sweep runs again.
        Err(ReadError::BudgetSpent) => {}
        Err(ReadError::Cloud(error)) => return Err(error),
    }
    Ok(())
}

struct ListedSeries {
    series: Vec<Series>,
    /// `(region, period_seconds)` pairs where listing failed, so that Region's cursor for that
    /// period is held back until the missed window is read (`#21770`).
    failed_listings: HashSet<(String, i64)>,
}

async fn list_aws_account_series(
    reader: &Reader<'_>,
    account_id: &str,
    active_pairs: &[String],
    added_metrics: &[CloudAddedMetric],
    units: &BTreeMap<String, UnitState>,
    warnings: &mut Vec<String>,
) -> Result<ListedSeries, CloudError> {
    let pairs: Vec<(String, &'static AwsNamespaceKeyMetrics)> = active_pairs
        .iter()
        .filter_map(|key| {
            let (region, namespace) = read_pair(key)?;
            let entry = aws_catalog::key_metrics()
                .iter()
                .find(|entry| entry.namespace == namespace)?;
            Some((region.to_string(), entry))
        })
        .collect();
    let namespace_additions: Vec<Vec<CloudAddedMetric>> = pairs
        .iter()
        .map(|(_, namespace)| type_additions_of_namespace(added_metrics, &namespace.namespace))
        .collect();
    let asks: Vec<_> = pairs
        .iter()
        .zip(&namespace_additions)
        .map(|((region, namespace), additions)| {
            reader.list_series(region, namespace, account_id, additions, units)
        })
        .collect();
    let listed: Vec<Result<Vec<Series>, ReadError>> =
        stream::iter(asks).buffered(CONCURRENCY).collect().await;
    let mut series: Vec<Series> = Vec::new();
    let mut failed_listings: HashSet<(String, i64)> = HashSet::new();
    for (((region, namespace), additions), outcome) in
        pairs.iter().zip(&namespace_additions).zip(listed)
    {
        match outcome {
            Ok(found) => series.extend(found),
            Err(ReadError::BudgetSpent) => {
                for metric in &namespace.metrics {
                    failed_listings.insert((region.clone(), metric.period_seconds));
                }
                for added in additions {
                    let period = added_key_metric(added, None).period_seconds;
                    failed_listings.insert((region.clone(), period));
                }
            }
            Err(error) => {
                if let Some(refused) = refused(&error) {
                    return Err(refused);
                }
                for metric in &namespace.metrics {
                    failed_listings.insert((region.clone(), metric.period_seconds));
                }
                for added in additions {
                    let period = added_key_metric(added, None).period_seconds;
                    failed_listings.insert((region.clone(), period));
                }
                warnings.push(format!(
                    "Could not list {} in {region}: {error}",
                    namespace.namespace
                ));
            }
        }
    }

    // The resources' own additions, on the series their listing found.
    for metric in resource_additions_to_read(added_metrics, account_id, active_pairs) {
        let learned = units.get(&metric.key).and_then(|state| state.unit.clone());
        if metric.split_by.is_some() {
            // Split (#9808): its series of each value, as CloudWatch lists them now.
            let period = added_key_metric(&metric, learned.as_deref()).period_seconds;
            let region = metric.region.as_deref().unwrap_or("").to_string();
            match reader
                .list_own_split_series(&metric, account_id, learned.as_deref())
                .await
            {
                Ok(found) => series.extend(found),
                Err(ReadError::BudgetSpent) => {
                    if !region.is_empty() {
                        failed_listings.insert((region, period));
                    }
                    break;
                }
                Err(error) => {
                    if let Some(refused) = refused(&error) {
                        return Err(refused);
                    }
                    if !region.is_empty() {
                        failed_listings.insert((region.clone(), period));
                    }
                    warnings.push(format!(
                        "Could not list {} {} in {}: {error}",
                        metric.namespace.as_deref().unwrap_or(""),
                        metric.name,
                        region
                    ));
                }
            }
            continue;
        }
        let listed = ListedMetric {
            namespace: metric.namespace.clone().unwrap_or_default(),
            metric_name: metric.name.clone(),
            dimensions: own_dimensions(&metric),
        };
        if let Some(resource) =
            resolve_series(&listed, account_id, metric.region.as_deref().unwrap_or(""))
        {
            series.push(Series {
                metric: listed,
                key_metric: added_key_metric(&metric, learned.as_deref()),
                resource,
                added_key: Some(metric.key.clone()),
            });
        }
    }
    Ok(ListedSeries {
        series,
        failed_listings,
    })
}

struct AwsMetricReadCtx<'a> {
    reader: &'a Reader<'a>,
    service_name: &'a str,
    connection_id: &'a str,
    account_id: &'a str,
    now: DateTime<Utc>,
}

struct AwsMetricReadAcc {
    cursors: Map<String, Value>,
    region_cursors: Map<String, Value>,
    groups: Groups,
    reported: HashSet<String>,
    unit_probes_left: usize,
}

fn region_cursor_key(region: &str, period_seconds: i64) -> String {
    format!("{region}|{period_seconds}")
}

async fn read_aws_metric_windows(
    ctx: &AwsMetricReadCtx<'_>,
    series: &[Series],
    to_read: &[&Series],
    failed_listings: &HashSet<(String, i64)>,
    units: &mut BTreeMap<String, UnitState>,
    acc: &mut AwsMetricReadAcc,
    warnings: &mut Vec<String>,
) -> Result<(), CloudError> {
    let mut periods: Vec<i64> = series
        .iter()
        .map(|entry| entry.key_metric.period_seconds)
        .chain(failed_listings.iter().map(|(_, period)| *period))
        .collect();
    periods.sort_unstable();
    periods.dedup();
    for period_seconds in periods {
        if ctx.reader.budget.is_spent() {
            break;
        }
        let cursor_key = period_seconds.to_string();
        let policy = metric_window_policy(period_seconds, AWS_METRIC_DELAY_MS, None);
        let shared_cursor = acc
            .cursors
            .get(&cursor_key)
            .and_then(Value::as_str)
            .map(str::to_string);

        // Pin any Region whose listing failed for this period so its missed window is read on recovery.
        let mut period_has_failure = false;
        for (region, failed_period) in failed_listings {
            if *failed_period == period_seconds {
                period_has_failure = true;
                let rk = region_cursor_key(region, period_seconds);
                if !acc.region_cursors.contains_key(&rk) {
                    if let Some(prev) = &shared_cursor {
                        acc.region_cursors.insert(rk, json!(prev));
                    }
                }
            }
        }

        let mut regions: Vec<String> = Vec::new();
        let mut by_region: HashMap<String, Vec<&Series>> = HashMap::new();
        for &entry in to_read
            .iter()
            .filter(|entry| entry.key_metric.period_seconds == period_seconds)
        {
            let region = entry.resource.region.clone();
            if !by_region.contains_key(&region) {
                regions.push(region.clone());
            }
            by_region.entry(region).or_default().push(entry);
        }

        // Regions whose series are left to an active AWS stream still advance their cursors
        // when nothing in that Region failed to list.
        let mut streamed_only_regions: Vec<String> = Vec::new();
        for entry in series
            .iter()
            .filter(|entry| entry.key_metric.period_seconds == period_seconds)
        {
            let region = &entry.resource.region;
            if !by_region.contains_key(region) && !streamed_only_regions.contains(region) {
                streamed_only_regions.push(region.clone());
            }
        }
        let mut latest_end: Option<DateTime<Utc>> = None;
        for region in &streamed_only_regions {
            if failed_listings.contains(&(region.clone(), period_seconds)) {
                continue;
            }
            let rk = region_cursor_key(region, period_seconds);
            let cursor = acc
                .region_cursors
                .get(&rk)
                .and_then(Value::as_str)
                .or(shared_cursor.as_deref());
            if let Some(window) = metric_window(&policy, cursor, ctx.now) {
                acc.region_cursors.insert(rk, json!(iso(window.end)));
                latest_end = Some(latest_end.map_or(window.end, |prev| prev.max(window.end)));
            }
        }

        let mut scheduled: Vec<(String, super::windows::MetricWindow)> = Vec::new();
        for region in regions {
            let rk = region_cursor_key(&region, period_seconds);
            let cursor = acc
                .region_cursors
                .get(&rk)
                .and_then(Value::as_str)
                .or(shared_cursor.as_deref());
            if let Some(window) = metric_window(&policy, cursor, ctx.now) {
                scheduled.push((region, window));
            }
        }
        if scheduled.is_empty() {
            if !period_has_failure {
                if let Some(end) = latest_end {
                    acc.cursors.insert(cursor_key, json!(iso(end)));
                }
            }
            continue;
        }

        // The units of the additions the calls read, asked in those calls where it is due
        // (#10077): no call more, only a few queries.
        let probes_of: Vec<Vec<UnitProbe>> = scheduled
            .iter()
            .map(|(region, _)| {
                let of_region = by_region.get(region).map_or(&[][..], Vec::as_slice);
                let probes = plan_unit_probes(
                    &unit_probe_additions(of_region),
                    units,
                    ctx.now,
                    MAX_QUERIES_PER_CALL.saturating_sub(of_region.len()),
                    acc.unit_probes_left,
                );
                acc.unit_probes_left = acc.unit_probes_left.saturating_sub(probes.len());
                probes
            })
            .collect();
        let asks: Vec<_> = scheduled
            .iter()
            .zip(&probes_of)
            .map(|((region, window), probes)| {
                let of_region = by_region.get(region).map_or(&[][..], Vec::as_slice);
                let queries: Vec<MetricQuery> = of_region
                    .iter()
                    .enumerate()
                    .map(|(index, item)| MetricQuery {
                        id: format!("q{index}"),
                        namespace: item.metric.namespace.clone(),
                        metric_name: item.metric.metric_name.clone(),
                        dimensions: item.metric.dimensions.clone(),
                        statistic: item.key_metric.statistic.clone(),
                        period_seconds,
                        unit: None,
                    })
                    .chain(
                        probes
                            .iter()
                            .flat_map(|probe| unit_probe_queries(probe, period_seconds)),
                    )
                    .collect();
                let reader = ctx.reader;
                let start = window.start;
                let end = window.end;
                async move {
                    reader
                        .cloudwatch(region)
                        .get_metric_data(&queries, start, end)
                        .await
                }
            })
            .collect();
        let read: Vec<Result<Vec<MetricResult>, ReadError>> =
            stream::iter(asks).buffered(CONCURRENCY).collect().await;

        // First fail fast if any Region refused credentials/permissions.
        for outcome in &read {
            if let Err(error) = outcome {
                if let Some(refused) = refused(error) {
                    return Err(refused);
                }
            }
        }

        // Each Region advances its own cursor when its read succeeded and none of its listings
        // failed; a Region that failed keeps its cursor so the next read fills the hole (`#21770`).
        for (((region, window), outcome), probes) in scheduled.iter().zip(read).zip(&probes_of) {
            let results = match outcome {
                Ok(results) => results,
                Err(ReadError::BudgetSpent) => {
                    period_has_failure = true;
                    continue;
                }
                Err(error) => {
                    period_has_failure = true;
                    let rk = region_cursor_key(region, period_seconds);
                    if !acc.region_cursors.contains_key(&rk) {
                        if let Some(prev) = &shared_cursor {
                            acc.region_cursors.insert(rk, json!(prev));
                        }
                    }
                    warnings.push(format!("Could not read metrics in {region}: {error}"));
                    continue;
                }
            };
            let of_region = by_region.get(region).map_or(&[][..], Vec::as_slice);
            // What the calls' unit queries say of each addition's unit (#10077); learned now,
            // this read's points are written with it.
            let mut learned_now: HashMap<String, String> = HashMap::new();
            for probe in probes {
                let before = units.get(&probe.key).and_then(|state| state.unit.clone());
                let next = read_unit_probe(probe, &results, units.get(&probe.key), ctx.now);
                if let Some(unit) = next
                    .unit
                    .clone()
                    .filter(|unit| Some(unit) != before.as_ref())
                {
                    learned_now.insert(probe.key.clone(), unit);
                }
                units.insert(probe.key.clone(), next);
            }
            for result in results {
                // A unit query's answer is no series of the read's.
                if is_unit_probe_result(&result.id) {
                    continue;
                }
                let Some(item) = result
                    .id
                    .strip_prefix('q')
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| of_region.get(index))
                else {
                    continue;
                };
                let learned = item.added_key.as_ref().and_then(|key| learned_now.get(key));
                let points: Vec<CloudMetricPoint> = result
                    .timestamps
                    .iter()
                    .zip(&result.values)
                    .map(|(time_ms, value)| CloudMetricPoint {
                        time_ms: *time_ms,
                        value: *value,
                    })
                    .collect();
                if !points.is_empty() {
                    acc.reported.insert(item.resource.identifier());
                }
                match learned {
                    Some(unit) => {
                        let mut item = (*item).clone();
                        item.key_metric.unit = unit.clone();
                        acc.groups.add(
                            ctx.service_name,
                            ctx.connection_id,
                            ctx.account_id,
                            region,
                            &item,
                            points,
                        );
                    }
                    None => acc.groups.add(
                        ctx.service_name,
                        ctx.connection_id,
                        ctx.account_id,
                        region,
                        item,
                        points,
                    ),
                }
            }
            let rk = region_cursor_key(region, period_seconds);
            if !failed_listings.contains(&(region.clone(), period_seconds)) {
                acc.region_cursors.insert(rk, json!(iso(window.end)));
                latest_end = Some(latest_end.map_or(window.end, |prev| prev.max(window.end)));
            }
        }
        if !period_has_failure {
            if let Some(end) = latest_end {
                acc.cursors.insert(cursor_key, json!(iso(end)));
            }
        }
    }
    Ok(())
}

async fn fetch_aws_resource_names(
    reader: &Reader<'_>,
    series: &[Series],
    warnings: &mut Vec<String>,
) -> HashMap<String, String> {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut regions: Vec<String> = Vec::new();
    for entry in series {
        if !regions.contains(&entry.resource.region) {
            regions.push(entry.resource.region.clone());
        }
    }
    let asks: Vec<_> = regions
        .iter()
        .map(|region| reader.name_tags(region))
        .collect();
    let tagged: Vec<Result<HashMap<String, String>, ReadError>> =
        stream::iter(asks).buffered(CONCURRENCY).collect().await;
    let mut refused_names = false;
    for outcome in tagged {
        match outcome {
            Ok(found) => names.extend(found),
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Permission => {
                refused_names = true;
            }
            Err(_) => {}
        }
    }
    if refused_names {
        warnings.push(NAME_TAGS_REFUSED_WARNING.to_string());
    }
    names
}

/// Reads one AWS account (`readOneAccount`): signs in, sweeps for where resources are when
/// that is due, lists the key metrics' series and reads their values since the last read.
/// A refused credential or permission fails the read; anything else is a warning.
pub async fn read_account(ask: AwsReadAsk<'_>) -> Result<CloudReadResult, CloudError> {
    let AwsReadAsk {
        held_regions,
        clouds,
        settings,
        state,
        service_name,
        connection_id,
        now,
        budget,
        added_metrics,
        aws_stream_coverage,
        aws_streamed_reading_sources,
    } = ask;
    let mut state = state.clone();
    let mut warnings: Vec<String> = Vec::new();
    let sts = sts_region(settings);
    let call = sign_in(clouds, settings, sts, "").await?;
    let keys = call.keys();
    let reader = Reader {
        clouds,
        keys,
        budget,
    };

    let inventory_due = is_older_than(
        state_text(&state, "inventoryAt").as_deref(),
        Duration::hours(1),
        now,
    );
    let mut accounts = state_strings(&state, "accounts");
    if inventory_due || accounts.is_empty() {
        accounts = vec![caller_identity(clouds, keys, sts).await?.account];
    }
    let account_id = accounts.first().cloned().unwrap_or_default();
    let mut active_pairs = state_strings(&state, "activePairs");
    state.insert(
        HELD_REGIONS.to_string(),
        json!(held_regions.get(&account_id).cloned().unwrap_or_default()),
    );

    // 1. Where resources are.
    sweep_aws_active_pairs(
        &reader,
        settings,
        &mut state,
        &mut active_pairs,
        &mut warnings,
        inventory_due,
        now,
    )
    .await?;
    state.insert("activePairs".to_string(), json!(active_pairs));
    state.insert("accounts".to_string(), json!(accounts));

    // 2. Each key metric's series, per Region and namespace in use.
    // The units the reads learned of the additions (#10077), of the ones that are still added:
    // asked again in this read where that is due.
    let mut units: BTreeMap<String, UnitState> = read_units(&state, added_metrics);
    let listed = list_aws_account_series(
        &reader,
        &account_id,
        &active_pairs,
        added_metrics,
        &units,
        &mut warnings,
    )
    .await?;
    let series = listed.series;
    let failed_listings = listed.failed_listings;

    // 3. Their values since the last read, per period - leaving to active AWS streams the key
    //    metrics their stacks carry (reading health metrics only when streamed readings are not
    //    fresh) and the added metrics of namespaces streamed whole (`everyMetric: true`).
    if let Some(fresh_sources) = aws_streamed_reading_sources {
        let read_for_health = get_aws_regions_read_for_streamed_health(
            &series,
            &account_id,
            aws_stream_coverage,
            fresh_sources,
        );
        if !read_for_health.is_empty() {
            warnings.push(format!(
                "The streams sent no resource health from {} lately, so it was read from CloudWatch.",
                read_for_health.join(", ")
            ));
        }
    }
    let to_read: Vec<&Series> = get_aws_series_to_read(
        &series,
        &account_id,
        aws_stream_coverage,
        aws_streamed_reading_sources,
    )
    .into_iter()
    .filter(|entry| {
        !(entry.added_key.is_some()
            && aws_stream_coverage.is_some_and(|coverage| {
                is_aws_namespace_streamed_whole(
                    coverage,
                    &account_id,
                    &entry.resource.region,
                    &entry.metric.namespace,
                )
            }))
    })
    .collect();

    let mut acc = AwsMetricReadAcc {
        cursors: state
            .get("cursors")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        region_cursors: state
            .get("regionCursors")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        groups: Groups::default(),
        reported: HashSet::new(),
        unit_probes_left: AWS_UNIT_PROBES_PER_READ,
    };
    let read_ctx = AwsMetricReadCtx {
        reader: &reader,
        service_name,
        connection_id,
        account_id: &account_id,
        now,
    };
    read_aws_metric_windows(
        &read_ctx,
        &series,
        &to_read,
        &failed_listings,
        &mut units,
        &mut acc,
        &mut warnings,
    )
    .await?;
    // Keep per-Region cursors bounded to Regions still active or pending retry.
    let kept_regions: HashSet<&str> = active_pairs
        .iter()
        .filter_map(|pair| read_pair(pair).map(|(region, _)| region))
        .chain(series.iter().map(|entry| entry.resource.region.as_str()))
        .chain(failed_listings.iter().map(|(region, _)| region.as_str()))
        .collect();
    acc.region_cursors
        .retain(|key, _| read_pair(key).is_some_and(|(region, _)| kept_regions.contains(region)));
    state.insert("cursors".to_string(), Value::Object(acc.cursors));
    if !acc.region_cursors.is_empty() {
        state.insert(
            "regionCursors".to_string(),
            Value::Object(acc.region_cursors),
        );
    } else {
        state.remove("regionCursors");
    }
    state.insert("awsAddedMetricUnits".to_string(), units_json(&units));

    // 4. Names for resources known by an id.
    let names = if inventory_due && !budget.is_spent() {
        fetch_aws_resource_names(&reader, &series, &mut warnings).await
    } else {
        HashMap::new()
    };

    let mut resources: Vec<DiscoveredResource> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    for entry in &series {
        if !known.insert(entry.resource.identifier()) {
            continue;
        }
        resources.push(DiscoveredResource {
            display_name: names
                .get(&entry.resource.provider_resource_id.to_lowercase())
                .cloned(),
            resource: entry.resource.clone(),
        });
    }

    let groups = acc.groups.into_groups();
    let spent = budget.is_spent();
    if spent {
        warnings.push(BUDGET_SPENT_WARNING.to_string());
    }
    Ok(CloudReadResult {
        accounts_read: if spent { Vec::new() } else { accounts.clone() },
        accounts,
        resources,
        completely_listed_accounts: Vec::new(),
        points_written: count_points(&groups),
        payloads: metrics_payloads(groups),
        reported: acc.reported,
        request_count: budget.used(),
        warnings,
        complete: !spent,
        next_state: state,
    })
}

/// The read of an AWS connection (`AwsCloudConnector.read`): every account of the organization
/// when it reads one, else its one account.
pub async fn read_aws(ask: AwsReadAsk<'_>) -> Result<CloudReadResult, CloudError> {
    if is_organization(ask.settings) {
        read_organization(ask).await
    } else {
        read_account(ask).await
    }
}

/// The settings a member account is read with: the same role, by name, in that account - the
/// one the organization's StackSet put there (`settingsForAccount`).
pub fn settings_for_account(settings: &ConnectionSettings, account_id: &str) -> ConnectionSettings {
    let mut member = settings.clone();
    let role_arn = role_for_account(&settings.config_text("roleArn"), account_id);
    member
        .config
        .insert("roleArn".to_string(), Value::from(role_arn));
    member
}

/// When an account of the organization was last read: its own read state's `metricsReadAt`.
fn metrics_read_at(previous: &Map<String, Value>, account_id: &str) -> Option<DateTime<Utc>> {
    previous
        .get(account_id)
        .and_then(|state| state.get("metricsReadAt"))
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// Every account of the organization, one after another, each with its own read state and the
/// one budget of the read - the account read least recently first, so a read that stops at
/// its limit reaches the others next time. An account whose role cannot be signed in to - the
/// StackSet has not reached it yet - is a warning, and the others are read
/// (`readOrganization`).
///
/// The accounts are listed from the management account once a day, or when none are known
/// (`getOrganizationAccounts`); a refused listing fails the read.
async fn read_organization(ask: AwsReadAsk<'_>) -> Result<CloudReadResult, CloudError> {
    let AwsReadAsk {
        clouds,
        settings,
        state,
        now,
        budget,
        ..
    } = ask;
    let mut state = state.clone();
    let mut listing_spent = false;
    if organization_listing_due(&state, now) {
        let call = sign_in(clouds, settings, sts_region(settings), "").await?;
        match refresh_organization_accounts(clouds, settings, call.keys(), &mut state, now, budget)
            .await
        {
            Ok(()) => {}
            // Read what is known; the listing is due again next time.
            Err(ReadError::BudgetSpent) => listing_spent = true,
            Err(ReadError::Cloud(error)) => return Err(error),
        }
    }
    let accounts = organization_accounts(&state);
    let previous: Map<String, Value> = state
        .get("accountStates")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut account_states = Map::new();
    let mut result = CloudReadResult {
        complete: !listing_spent,
        ..CloudReadResult::default()
    };
    let total = state
        .get("organizationAccountCount")
        .and_then(Value::as_u64)
        .and_then(|count| usize::try_from(count).ok())
        .filter(|count| *count > 0)
        .unwrap_or(accounts.len());
    if let Some(warning) = organization_limit_warning(total, "accounts") {
        result.warnings.push(warning);
    }
    let ordered =
        order_least_recently_read(accounts.clone(), |(id, _)| metrics_read_at(&previous, id));
    for (id, name) in ordered {
        let shown = if name.is_empty() { &id } else { &name };
        let account_state: Map<String, Value> = previous
            .get(&id)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| {
                let mut fresh = Map::new();
                fresh.insert("accounts".to_string(), json!([id]));
                fresh
            });
        if budget.is_spent() {
            account_states.insert(id, Value::Object(account_state));
            result.complete = false;
            continue;
        }
        let member = settings_for_account(settings, &id);
        let read = read_account(AwsReadAsk {
            settings: &member,
            state: &account_state,
            ..ask
        })
        .await;
        match read {
            Ok(read) => {
                let mut next = read.next_state;
                next.insert("metricsReadAt".to_string(), json!(iso(now)));
                result.accounts.extend(read.accounts);
                result.accounts_read.extend(read.accounts_read);
                result.resources.extend(read.resources);
                result.payloads.extend(read.payloads);
                result.points_written += read.points_written;
                result.reported.extend(read.reported);
                result.warnings.extend(
                    read.warnings
                        .iter()
                        .map(|warning| format!("{shown}: {warning}")),
                );
                result.complete = result.complete && read.complete;
                account_states.insert(id, Value::Object(next));
            }
            Err(error) => {
                // Tried: the others go first next time.
                result.warnings.push(
                    if matches!(error.kind, FailureKind::Authentication | FailureKind::Permission) {
                        format!(
                            "Could not sign in to {shown} ({id}): its role is not there yet, or does not trust this OneUptime. The setup command's StackSet adds it to every account."
                        )
                    } else {
                        format!("Could not read {shown} ({id}): {}", error.message)
                    },
                );
                let mut tried = account_state;
                tried.insert("metricsReadAt".to_string(), json!(iso(now)));
                account_states.insert(id, Value::Object(tried));
            }
        }
    }
    state.insert("accountStates".to_string(), Value::Object(account_states));
    state.insert(
        "accounts".to_string(),
        json!(accounts.into_iter().map(|(id, _)| id).collect::<Vec<_>>()),
    );
    result.request_count = budget.used();
    result.warnings.truncate(ORGANIZATION_MAX_WARNINGS);
    result.next_state = state;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_reads::aws_cloudwatch::Dimension;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn time(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_time_is_older_than_an_age_or_no_time_at_all() {
        let now = time("2026-12-18T10:00:00Z");
        assert!(is_older_than(None, Duration::hours(1), now));
        assert!(is_older_than(Some("soon"), Duration::hours(1), now));
        assert!(is_older_than(
            Some("2026-12-18T09:00:00.000Z"),
            Duration::hours(1),
            now
        ));
        assert!(!is_older_than(
            Some("2026-12-18T09:00:01.000Z"),
            Duration::hours(1),
            now
        ));
    }

    /// What a resource says of its Region is not always one of AWS: nothing else is asked.
    #[test]
    fn a_connection_holds_resources_in_regions_of_aws_alone() {
        let row = |account: &str, region: &str| HeldRow {
            id: Uuid::new_v4(),
            resource_identifier: format!("{account}/{region}"),
            cloud_account_id: account.to_string(),
            cloud_resource_type: "AWS::EC2::Instance".to_string(),
            cloud_region: region.to_string(),
            is_archived: false,
        };
        let held = held_regions(&[
            row("111111111111", "eu-west-1"),
            row("111111111111", "EU-West-1"),
            row("111111111111", "ap-south-1"),
            row("222222222222", "us-east-1"),
            row("222222222222", ""),
            row("222222222222", "global"),
            row("333333333333", "eu-west-1.example.com"),
        ]);
        let of = |account: &str| -> Vec<&str> {
            let regions = held.get(account).into_iter().flatten();
            regions.map(String::as_str).collect()
        };
        assert_eq!(of("111111111111"), ["ap-south-1", "eu-west-1"]);
        assert_eq!(of("222222222222"), ["us-east-1"]);
        assert!(of("333333333333").is_empty());
    }

    #[test]
    fn a_pair_is_a_region_and_a_namespace() {
        assert_eq!(
            read_pair("eu-west-1|AWS/EC2"),
            Some(("eu-west-1", "AWS/EC2"))
        );
        assert_eq!(read_pair("|AWS/EC2"), None);
        assert_eq!(read_pair("eu-west-1"), None);
        // CloudFront is read in us-east-1 alone.
        assert!(namespaces_for("us-east-1")
            .iter()
            .any(|entry| entry.namespace == "AWS/CloudFront"));
        assert!(!namespaces_for("eu-west-1")
            .iter()
            .any(|entry| entry.namespace == "AWS/CloudFront"));
    }

    #[test]
    fn a_series_is_written_with_its_namespace_name_and_dimensions() {
        let metric = ListedMetric {
            namespace: "AWS/EC2".to_string(),
            metric_name: "CPUUtilization".to_string(),
            dimensions: vec![Dimension {
                name: "InstanceId".to_string(),
                value: "i-1".to_string(),
            }],
        };
        assert_eq!(
            datapoint_attributes(&metric)
                .iter()
                .map(|attribute| attribute.key.as_str())
                .collect::<Vec<_>>(),
            vec!["Namespace", "MetricName", "Dimensions"]
        );
        assert_eq!(
            resource_attributes("aws-prod", "c-1", "210987654321", "eu-west-1")
                .iter()
                .map(|attribute| attribute.key.as_str())
                .collect::<Vec<_>>(),
            vec![
                "service.name",
                "cloud.provider",
                "oneuptime.cloud.connection.id",
                "cloud.account.id",
                "cloud.region"
            ]
        );
    }

    #[tokio::test]
    async fn aws_reader_sweep_list_series_splits_and_name_tags_work_against_local_axum(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(is_stopping(&ReadError::BudgetSpent));
        assert!(is_stopping(&ReadError::Cloud(CloudError {
            kind: FailureKind::Permission,
            ..CloudError::settings("denied")
        })));
        assert!(!is_stopping(&ReadError::Cloud(CloudError::settings(
            "other"
        ))));
        assert!(refused(&ReadError::Cloud(CloudError {
            kind: FailureKind::Authentication,
            ..CloudError::settings("bad auth")
        }))
        .is_some());
        assert!(refused(&ReadError::BudgetSpent).is_none());

        let app = Router::new().route(
            "/{*rest}",
            any(|headers: HeaderMap, body: String| async move {
                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if target == "ResourceGroupsTaggingAPI_20170126.GetResources" {
                    return (
                        StatusCode::OK,
                        json!({
                            "ResourceTagMappingList": [{
                                "ResourceARN": "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc123",
                                "Tags": [{ "Key": "Name", "Value": "web-prod-01" }]
                            }]
                        })
                        .to_string(),
                    );
                }
                if target.ends_with(".ListMetrics") {
                    if body.contains("AWS/EC2") {
                        return (
                            StatusCode::OK,
                            json!({
                                "Metrics": [
                                    {
                                        "Namespace": "AWS/EC2",
                                        "MetricName": "CPUUtilization",
                                        "Dimensions": [{ "Name": "InstanceId", "Value": "i-0abc123" }]
                                    },
                                    {
                                        "Namespace": "AWS/EC2",
                                        "MetricName": "CustomSplit",
                                        "Dimensions": [
                                            { "Name": "InstanceId", "Value": "i-0abc123" },
                                            { "Name": "Queue", "Value": "fast" }
                                        ]
                                    }
                                ]
                            })
                            .to_string(),
                        );
                    }
                    return (StatusCode::OK, json!({ "Metrics": [] }).to_string());
                }
                (StatusCode::OK, "{}".to_string())
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".to_string(),
            secret_access_key: "SECRETEXAMPLE".to_string(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys.clone())?;
        let budget = ReadBudget::new(200, std::time::Duration::from_secs(10));
        let reader = Reader {
            clouds: &clouds,
            keys: &keys,
            budget: &budget,
        };

        // 1. sweep discovers AWS/EC2 in us-east-1
        let swept = reader
            .sweep(&["us-east-1".to_string()])
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(swept.active_pairs.iter().any(|p| p == "us-east-1|AWS/EC2"));

        // 2. list_series with a split addition + list_own_split_series
        let ec2_ns = namespaces_for("us-east-1")
            .into_iter()
            .find(|n| n.namespace == "AWS/EC2")
            .ok_or("ec2 ns")?;
        let split_addition = CloudAddedMetric {
            key: "k-split".to_string(),
            provider: "aws".to_string(),
            scope: "resourceType".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            cloud_resource_id: None,
            azure_resource_id: None,
            account_id: Some("123456789012".to_string()),
            region: Some("us-east-1".to_string()),
            dimensions: Some(vec![crate::cloud_connections::CloudAddedMetricDimension {
                name: "InstanceId".to_string(),
                value: "i-0abc123".to_string(),
            }]),
            resource_labels: None,
            namespace: Some("AWS/EC2".to_string()),
            name: "CustomSplit".to_string(),
            aggregation: "Average".to_string(),
            grain: None,
            unit: "Count".to_string(),
            split_by: Some("Queue".to_string()),
            resource_label_keys: None,
            added_at: "2026-12-01T00:00:00Z".to_string(),
            added_by_user_id: None,
        };
        let series = reader
            .list_series(
                "us-east-1",
                ec2_ns,
                "123456789012",
                std::slice::from_ref(&split_addition),
                &BTreeMap::new(),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!series.is_empty());

        let own_split = reader
            .list_own_split_series(&split_addition, "123456789012", Some("Count"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(own_split.len(), 1);

        // 3. name_tags returns ARN -> Name
        let tags = reader
            .name_tags("us-east-1")
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(
            tags.get("arn:aws:ec2:us-east-1:123456789012:instance/i-0abc123")
                .map(String::as_str),
            Some("web-prod-01")
        );
        Ok(())
    }

    #[tokio::test]
    async fn aws_read_coverage_push_full_account_and_organization_flows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: is_stopping, refused, settings_for_account, read_pair
        assert!(is_stopping(&ReadError::BudgetSpent));
        assert!(is_stopping(&ReadError::Cloud(CloudError {
            message: "denied".into(),
            kind: FailureKind::Permission,
            status: Some(403),
            body: String::new(),
        })));
        assert!(refused(&ReadError::Cloud(CloudError {
            message: "auth".into(),
            kind: FailureKind::Authentication,
            status: Some(401),
            body: String::new(),
        }))
        .is_some());
        assert!(refused(&ReadError::BudgetSpent).is_none());

        // Local mock covering:
        // - STS AssumeRole (rejecting probe ExternalId, succeeding for project ExternalId; failing for acct 222222222222 with 403 and 333333333333 with 500)
        // - STS GetCallerIdentity
        // - CloudWatch ListMetrics (us-east-1 EC2 + custom metric + split; eu-west-1 unreachable 401 -> unreachable_regions warning)
        // - CloudWatch GetMetricData (points + unit probe learning + partial failure on us-west-2)
        // - ResourceGroupsTaggingAPI GetResources (403 AccessDenied -> NAME_TAGS_REFUSED_WARNING)
        let proj_id = Uuid::nil();
        let expected_ext = crate::cloud_savings::aws::external_id_for_project(&proj_id.to_string());
        let expected_ext_srv = expected_ext.clone();

        let app = Router::new().route(
            "/{*rest}",
            any(
                move |axum::extract::Path(rest): axum::extract::Path<String>,
                      headers: HeaderMap,
                      body: axum::body::Bytes| {
                    let ext = expected_ext_srv.clone();
                    async move {
                        let target = headers
                            .get("x-amz-target")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        let body_s = String::from_utf8_lossy(&body);
                        if rest.contains("/sts/") {
                            if body_s.contains("Action=GetCallerIdentity") {
                                return (
                                    StatusCode::OK,
                                    "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111111111111</Account></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
                                );
                            }
                            if body_s.contains("Action=AssumeRole") {
                                if body_s.contains("222222222222") {
                                    return (
                                        StatusCode::FORBIDDEN,
                                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>No role</Message></Error></ErrorResponse>".to_string(),
                                    );
                                }
                                if body_s.contains("333333333333") {
                                    return (
                                        StatusCode::INTERNAL_SERVER_ERROR,
                                        "<ErrorResponse><Error><Code>InternalFailure</Code><Message>Transient STS error</Message></Error></ErrorResponse>".to_string(),
                                    );
                                }
                                if !body_s.contains(&ext) {
                                    return (
                                        StatusCode::FORBIDDEN,
                                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExternalId mismatch</Message></Error></ErrorResponse>".to_string(),
                                    );
                                }
                                return (
                                    StatusCode::OK,
                                    "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAOK</AccessKeyId><SecretAccessKey>SECRETOK</SecretAccessKey><SessionToken>TOKOK</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
                                );
                            }
                        }
                        if target.contains("ResourceGroupsTaggingAPI") {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"__type": "AccessDeniedException", "message": "tag:GetResources denied"}).to_string(),
                            );
                        }
                        if rest.contains("eu-west-1") {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"__type": "UnrecognizedClientException", "message": "Region not opted in"}).to_string(),
                            );
                        }
                        if target.contains("ListMetrics") {
                            if body_s.contains("SplitErrMetric") {
                                return (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    json!({"__type": "InternalServiceFault", "message": "split list error"}).to_string(),
                                );
                            }
                            if body_s.contains("\"AWS/EC2\"")
                                && (body_s.contains("CPUUtilization")
                                    || body_s.contains("CustomOwn")
                                    || body_s.contains("CustomType"))
                            {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "Metrics": [
                                            {
                                                "Namespace": "AWS/EC2",
                                                "MetricName": "CPUUtilization",
                                                "Dimensions": [
                                                    { "Name": "InstanceId", "Value": "i-0000000000000001" }
                                                ]
                                            },
                                            {
                                                "Namespace": "AWS/EC2",
                                                "MetricName": "CustomType",
                                                "Dimensions": [
                                                    { "Name": "InstanceId", "Value": "i-0000000000000001" }
                                                ]
                                            }
                                        ]
                                    })
                                    .to_string(),
                                );
                            }
                            return (StatusCode::OK, json!({"Metrics": []}).to_string());
                        }
                        if target.contains("GetMetricData") {
                            if body_s.contains("FailDataMetric") {
                                return (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    json!({"__type": "InternalServiceFault", "message": "data read failed"}).to_string(),
                                );
                            }
                            let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                            let queries = parsed
                                .get("MetricDataQueries")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            let results: Vec<Value> = queries
                                .iter()
                                .filter_map(|q| {
                                    let id = q.get("Id")?.as_str()?;
                                    let unit = q
                                        .pointer("/MetricStat/Unit")
                                        .and_then(Value::as_str);
                                    if unit.is_some() && unit != Some("Percent") {
                                        return Some(json!({
                                            "Id": id,
                                            "Timestamps": [],
                                            "Values": []
                                        }));
                                    }
                                    Some(json!({
                                        "Id": id,
                                        "Timestamps": [1_766_051_700.0],
                                        "Values": [37.5]
                                    }))
                                })
                                .collect();
                            return (
                                StatusCode::OK,
                                json!({ "MetricDataResults": results }).to_string(),
                            );
                        }
                        (StatusCode::OK, "{}".to_string())
                    }
                },
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: "SECRETEXAMPLE".into(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys)?;
        let now = time("2026-12-18T10:05:00Z");

        let single_settings = ConnectionSettings {
            project_id: proj_id,
            connection_id: Uuid::nil(),
            provider: "aws".into(),
            config: Map::from_iter([
                (
                    "roleArn".into(),
                    json!("arn:aws:iam::111111111111:role/OneUptimeRead"),
                ),
                ("regions".into(), json!("us-east-1,eu-west-1")),
            ]),
            secrets: Map::new(),
        };
        let added = vec![
            CloudAddedMetric {
                key: "k-type".into(),
                provider: "aws".into(),
                scope: "resourceType".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_resource_id: None,
                azure_resource_id: None,
                account_id: Some("111111111111".into()),
                region: Some("us-east-1".into()),
                dimensions: None,
                resource_labels: None,
                namespace: Some("AWS/EC2".into()),
                name: "CustomType".into(),
                aggregation: "Average".into(),
                grain: None,
                unit: String::new(),
                split_by: None,
                resource_label_keys: None,
                added_at: "2026-12-01T00:00:00Z".into(),
                added_by_user_id: None,
            },
            CloudAddedMetric {
                key: "k-own".into(),
                provider: "aws".into(),
                scope: "resource".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_resource_id: Some("res-1".into()),
                azure_resource_id: None,
                account_id: Some("111111111111".into()),
                region: Some("us-east-1".into()),
                dimensions: Some(vec![crate::cloud_connections::CloudAddedMetricDimension {
                    name: "InstanceId".into(),
                    value: "i-0000000000000001".into(),
                }]),
                resource_labels: None,
                namespace: Some("AWS/EC2".into()),
                name: "CustomOwn".into(),
                aggregation: "Average".into(),
                grain: None,
                unit: String::new(),
                split_by: None,
                resource_label_keys: None,
                added_at: "2026-12-01T00:00:00Z".into(),
                added_by_user_id: None,
            },
            CloudAddedMetric {
                key: "k-own-split-err".into(),
                provider: "aws".into(),
                scope: "resource".into(),
                resource_type: "AWS::EC2::Instance".into(),
                cloud_resource_id: Some("res-1".into()),
                azure_resource_id: None,
                account_id: Some("111111111111".into()),
                region: Some("us-east-1".into()),
                dimensions: Some(vec![crate::cloud_connections::CloudAddedMetricDimension {
                    name: "InstanceId".into(),
                    value: "i-0000000000000001".into(),
                }]),
                resource_labels: None,
                namespace: Some("AWS/EC2".into()),
                name: "SplitErrMetric".into(),
                aggregation: "Average".into(),
                grain: None,
                unit: String::new(),
                split_by: Some("StatusCode".into()),
                resource_label_keys: None,
                added_at: "2026-12-01T00:00:00Z".into(),
                added_by_user_id: None,
            },
        ];

        // 1. Single-account read_aws with unreachable eu-west-1 warning, unit probe learning, and name_tags 403 warning
        let budget = ReadBudget::new(400, std::time::Duration::from_secs(10));
        let res = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &single_settings,
            state: &Map::new(),
            service_name: "aws-prod",
            connection_id: "conn-aws",
            now,
            budget: &budget,
            added_metrics: &added,
            aws_stream_coverage: None,
            aws_streamed_reading_sources: Some(&HashSet::new()),
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res.accounts, vec!["111111111111"]);
        assert!(!res.resources.is_empty());
        assert!(res.points_written >= 1);
        assert!(res.warnings.iter().any(|w| w.contains("eu-west-1")));
        assert!(res.warnings.iter().any(|w| w == NAME_TAGS_REFUSED_WARNING));

        // 2. Organization-mode read_aws: 1 ok account, 1 403 missing role warning, 1 500 error warning, org limit warning
        let mut org_settings = single_settings.clone();
        org_settings
            .config
            .insert("readScope".into(), json!("organization"));
        org_settings
            .config
            .insert("regions".into(), json!("us-east-1"));
        let org_state = Map::from_iter([
            (
                "organizationListedAt".into(),
                json!("2026-12-18T09:00:00.000Z"),
            ),
            (
                "organizationAccounts".into(),
                json!([
                    {"id": "111111111111", "name": "Prod"},
                    {"id": "222222222222", "name": "Unready"},
                    {"id": "333333333333", "name": ""}
                ]),
            ),
            ("organizationAccountCount".into(), json!(200)),
        ]);
        let org_budget = ReadBudget::new(500, std::time::Duration::from_secs(10));
        let org_res = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &org_settings,
            state: &org_state,
            service_name: "aws-org",
            connection_id: "conn-org",
            now,
            budget: &org_budget,
            added_metrics: &[],
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;
        assert!(org_res.accounts.contains(&"111111111111".to_string()));
        assert!(org_res.warnings.iter().any(|w| w.contains("StackSet")));
        assert!(org_res.warnings.iter().any(|w| w.contains("333333333333")));

        // 3. Auto-region sweep with existing activePairs + 1-call budget triggers BudgetSpent in sweep/list/get_metric_data
        let mut auto_settings = single_settings.clone();
        auto_settings.config.remove("regions");
        let pre_state = Map::from_iter([
            ("fullSweepAt".into(), json!("2026-12-18T09:30:00.000Z")),
            ("inventoryAt".into(), json!("2026-12-18T08:00:00.000Z")),
            ("activePairs".into(), json!(["us-east-1|AWS/EC2"])),
        ]);
        let auto_res = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &auto_settings,
            state: &pre_state,
            service_name: "aws-auto",
            connection_id: "conn-auto",
            now,
            budget: &budget,
            added_metrics: &added,
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(auto_res.accounts, vec!["111111111111"]);

        let tight_budget = ReadBudget::new(1, std::time::Duration::from_secs(10));
        let tight_res = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &auto_settings,
            state: &pre_state,
            service_name: "aws-tight",
            connection_id: "conn-tight",
            now,
            budget: &tight_budget,
            added_metrics: &added,
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;
        assert!(!tight_res.complete);

        // 4. GetMetricData 500 error in a region drops that window with warning (lines 1123-1134)
        let fail_added = vec![CloudAddedMetric {
            key: "k-fail-data".into(),
            provider: "aws".into(),
            scope: "resource".into(),
            resource_type: "AWS::EC2::Instance".into(),
            cloud_resource_id: Some("res-1".into()),
            azure_resource_id: None,
            account_id: Some("111111111111".into()),
            region: Some("us-east-1".into()),
            dimensions: Some(vec![crate::cloud_connections::CloudAddedMetricDimension {
                name: "InstanceId".into(),
                value: "i-0000000000000001".into(),
            }]),
            resource_labels: None,
            namespace: Some("AWS/EC2".into()),
            name: "FailDataMetric".into(),
            aggregation: "Average".into(),
            grain: None,
            unit: String::new(),
            split_by: None,
            resource_label_keys: None,
            added_at: "2026-12-01T00:00:00Z".into(),
            added_by_user_id: None,
        }];
        let fail_data_res = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &auto_settings,
            state: &pre_state,
            service_name: "aws-fail-data",
            connection_id: "conn-fail-data",
            now,
            budget: &ReadBudget::new(200, std::time::Duration::from_secs(10)),
            added_metrics: &fail_added,
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;
        assert!(fail_data_res
            .warnings
            .iter()
            .any(|w| w.contains("Could not read metrics")));

        srv.abort();
        Ok(())
    }

    /// REGRESSION (#21770): A transient CloudWatch failure during an hourly sweep keeps the
    /// Region's and service's active pairs, emits warnings even in auto-region mode, pins that
    /// Region's cursor, and fills the missed window on recovery without duplicating healthy Regions.
    #[tokio::test]
    async fn transient_sweep_and_listing_failures_keep_pairs_warn_and_fill_holes_on_recovery(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let fail_eu_all = Arc::new(AtomicBool::new(true));
        let fail_us_rds = Arc::new(AtomicBool::new(true));
        let seen_data_windows: Arc<Mutex<Vec<(String, i64, i64)>>> =
            Arc::new(Mutex::new(Vec::new()));

        let fail_eu_srv = Arc::clone(&fail_eu_all);
        let fail_rds_srv = Arc::clone(&fail_us_rds);
        let windows_srv = Arc::clone(&seen_data_windows);

        let app = Router::new().route(
            "/{*rest}",
            any(
                move |axum::extract::Path(rest): axum::extract::Path<String>,
                      headers: HeaderMap,
                      body: axum::body::Bytes| {
                    let fail_eu = Arc::clone(&fail_eu_srv);
                    let fail_rds = Arc::clone(&fail_rds_srv);
                    let windows = Arc::clone(&windows_srv);
                    async move {
                        let target = headers
                            .get("x-amz-target")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        let body_s = String::from_utf8_lossy(&body);
                        if rest.contains("/sts/") {
                            return (
                                StatusCode::OK,
                                "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111111111111</Account></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
                            );
                        }
                        if rest.contains("me-south-1") {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"__type": "UnrecognizedClientException", "message": "Region not opted in"}).to_string(),
                            );
                        }
                        if rest.contains("eu-west-1") && fail_eu.load(Ordering::SeqCst) {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"__type": "ServiceUnavailable", "message": "eu-west-1 busy"}).to_string(),
                            );
                        }
                        if rest.contains("us-east-1")
                            && body_s.contains("\"AWS/RDS\"")
                            && fail_rds.load(Ordering::SeqCst)
                        {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"__type": "ServiceUnavailable", "message": "rds list busy"}).to_string(),
                            );
                        }
                        if target.contains("ListMetrics") {
                            let region_ec2 = if rest.contains("eu-west-1") {
                                "i-eu1"
                            } else {
                                "i-us1"
                            };
                            if body_s.contains("\"AWS/EC2\"")
                                && body_s.contains("CPUUtilization")
                            {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "Metrics": [{
                                            "Namespace": "AWS/EC2",
                                            "MetricName": "CPUUtilization",
                                            "Dimensions": [{ "Name": "InstanceId", "Value": region_ec2 }]
                                        }]
                                    })
                                    .to_string(),
                                );
                            }
                            if body_s.contains("\"AWS/RDS\"")
                                && body_s.contains("CPUUtilization")
                                && rest.contains("us-east-1")
                            {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "Metrics": [{
                                            "Namespace": "AWS/RDS",
                                            "MetricName": "CPUUtilization",
                                            "Dimensions": [{ "Name": "DBInstanceIdentifier", "Value": "db-us1" }]
                                        }]
                                    })
                                    .to_string(),
                                );
                            }
                            return (StatusCode::OK, json!({"Metrics": []}).to_string());
                        }
                        if target.contains("GetMetricData") {
                            let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                            let start = parsed.get("StartTime").and_then(Value::as_i64).unwrap_or(0);
                            let end = parsed.get("EndTime").and_then(Value::as_i64).unwrap_or(0);
                            let region = if rest.contains("eu-west-1") {
                                "eu-west-1"
                            } else {
                                "us-east-1"
                            };
                            windows.lock().push((region.to_string(), start, end));
                            let queries = parsed
                                .get("MetricDataQueries")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            let results: Vec<Value> = queries
                                .iter()
                                .filter_map(|q| {
                                    let id = q.get("Id")?.as_str()?;
                                    Some(json!({
                                        "Id": id,
                                        "Timestamps": [end - 300],
                                        "Values": [25.0]
                                    }))
                                })
                                .collect();
                            return (
                                StatusCode::OK,
                                json!({ "MetricDataResults": results }).to_string(),
                            );
                        }
                        (StatusCode::OK, "{}".to_string())
                    }
                },
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: "SECRETEXAMPLE".into(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys)?;
        let auto_settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "aws".into(),
            config: Map::from_iter([("authMethod".into(), json!("aws-access-key"))]),
            secrets: Map::from_iter([
                ("accessKeyId".into(), json!("AKIAEXAMPLE")),
                ("secretAccessKey".into(), json!("SECRETEXAMPLE")),
            ]),
        };

        // Hourly sweep due in auto-region mode (AWS_METRIC_DELAY_MS is 10m, so at 10:10Z the window
        // ends at 10:00Z):
        // - eu-west-1 returns 503 (transient -> MUST keep activePairs and warn)
        // - us-east-1 AWS/RDS returns 503 (transient service -> MUST keep activePairs and warn)
        // - me-south-1 returns UnrecognizedClientException (disabled -> MUST drop, silent in auto mode)
        let t1 = time("2026-12-18T10:10:00Z");
        let initial_state = Map::from_iter([
            ("accounts".into(), json!(["111111111111"])),
            ("fullSweepAt".into(), json!("2026-12-18T09:00:00.000Z")),
            ("inventoryAt".into(), json!("2026-12-18T08:00:00.000Z")),
            (
                "activePairs".into(),
                json!([
                    "us-east-1|AWS/EC2",
                    "us-east-1|AWS/RDS",
                    "eu-west-1|AWS/EC2",
                    "me-south-1|AWS/EC2"
                ]),
            ),
            (
                "cursors".into(),
                json!({ "300": "2026-12-18T09:55:00.000Z" }),
            ),
        ]);
        let r1 = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &auto_settings,
            state: &initial_state,
            service_name: "aws-auto",
            connection_id: "conn-auto",
            now: t1,
            budget: &ReadBudget::new(400, std::time::Duration::from_secs(10)),
            added_metrics: &[],
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;

        let kept_pairs = state_strings(&r1.next_state, "activePairs");
        assert!(
            kept_pairs.iter().any(|p| p == "eu-west-1|AWS/EC2"),
            "transiently unreachable region must keep its pairs: {kept_pairs:?}"
        );
        assert!(
            kept_pairs.iter().any(|p| p == "us-east-1|AWS/RDS"),
            "service whose sweep failed transiently must keep its pair: {kept_pairs:?}"
        );
        assert!(
            !kept_pairs.iter().any(|p| p.starts_with("me-south-1|")),
            "disabled/unopted region should be dropped: {kept_pairs:?}"
        );
        assert!(
            r1.warnings.iter().any(|w| w.contains("eu-west-1")),
            "auto-region mode must warn about transiently unreachable eu-west-1: {:?}",
            r1.warnings
        );
        assert!(
            r1.warnings
                .iter()
                .any(|w| w.contains("AWS/RDS") && w.contains("us-east-1")),
            "must warn about failed service AWS/RDS in us-east-1: {:?}",
            r1.warnings
        );
        assert!(
            !r1.warnings.iter().any(|w| w.contains("me-south-1")),
            "auto-region mode must stay silent for disabled opt-in regions: {:?}",
            r1.warnings
        );
        // Cursor for eu-west-1 must stay pinned at 09:55:00Z so the missed window is recovered.
        assert_eq!(
            r1.next_state
                .get("regionCursors")
                .and_then(|v| v.get("eu-west-1|300")),
            Some(&json!("2026-12-18T09:55:00.000Z")),
            "state: {:?}",
            r1.next_state
        );
        assert_eq!(
            r1.next_state.get("cursors").and_then(|v| v.get("300")),
            Some(&json!("2026-12-18T09:55:00.000Z"))
        );

        // Now AWS recovers on the next ordinary read (5 minutes later, no sweep due).
        // us-east-1 recovers RDS and eu-west-1 recovers EC2: eu-west-1 must read from 09:55:00Z
        // (filling the missed 5-minute hole!) up to 10:05:00Z.
        fail_eu_all.store(false, Ordering::SeqCst);
        fail_us_rds.store(false, Ordering::SeqCst);
        seen_data_windows.lock().clear();
        let t2 = time("2026-12-18T10:15:00Z");
        let r2 = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &auto_settings,
            state: &r1.next_state,
            service_name: "aws-auto",
            connection_id: "conn-auto",
            now: t2,
            budget: &ReadBudget::new(400, std::time::Duration::from_secs(10)),
            added_metrics: &[],
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;

        let recorded = seen_data_windows.lock().clone();
        assert!(
            recorded.iter().any(|(region, start, end)| {
                region == "eu-west-1"
                    && *start == time("2026-12-18T09:55:00Z").timestamp()
                    && *end == time("2026-12-18T10:05:00Z").timestamp()
            }),
            "eu-west-1 must fill the missed window starting at 09:55:00Z: {recorded:?}"
        );
        assert_eq!(
            r2.next_state.get("cursors").and_then(|v| v.get("300")),
            Some(&json!("2026-12-18T10:05:00.000Z"))
        );

        // Ordinary (non-sweep) read where ONLY eu-west-1 fails ListMetrics:
        // us-east-1 advances to 10:10:00Z; eu-west-1 stays pinned at 10:05:00Z;
        // on recovery at t4, us-east-1 reads [10:10, 10:15) (no duplicates) while
        // eu-west-1 reads [10:05, 10:15) (filling the 5-minute hole!).
        fail_eu_all.store(true, Ordering::SeqCst);
        seen_data_windows.lock().clear();
        let t3 = time("2026-12-18T10:20:00Z");
        let r3 = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &auto_settings,
            state: &r2.next_state,
            service_name: "aws-auto",
            connection_id: "conn-auto",
            now: t3,
            budget: &ReadBudget::new(400, std::time::Duration::from_secs(10)),
            added_metrics: &[],
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(
            r3.next_state
                .get("regionCursors")
                .and_then(|v| v.get("us-east-1|300")),
            Some(&json!("2026-12-18T10:10:00.000Z"))
        );
        assert_eq!(
            r3.next_state
                .get("regionCursors")
                .and_then(|v| v.get("eu-west-1|300")),
            Some(&json!("2026-12-18T10:05:00.000Z"))
        );

        fail_eu_all.store(false, Ordering::SeqCst);
        seen_data_windows.lock().clear();
        let t4 = time("2026-12-18T10:25:00Z");
        let r4 = read_aws(AwsReadAsk {
            held_regions: &HeldRegions::new(),
            clouds: &clouds,
            settings: &auto_settings,
            state: &r3.next_state,
            service_name: "aws-auto",
            connection_id: "conn-auto",
            now: t4,
            budget: &ReadBudget::new(400, std::time::Duration::from_secs(10)),
            added_metrics: &[],
            aws_stream_coverage: None,
            aws_streamed_reading_sources: None,
        })
        .await
        .map_err(|e| e.message)?;
        let recovery = seen_data_windows.lock().clone();
        assert!(
            recovery.iter().any(|(region, start, end)| {
                region == "us-east-1"
                    && *start == time("2026-12-18T10:10:00Z").timestamp()
                    && *end == time("2026-12-18T10:15:00Z").timestamp()
            }),
            "healthy region must not re-read already-written window: {recovery:?}"
        );
        assert!(
            recovery.iter().any(|(region, start, end)| {
                region == "eu-west-1"
                    && *start == time("2026-12-18T10:05:00Z").timestamp()
                    && *end == time("2026-12-18T10:15:00Z").timestamp()
            }),
            "failed region must recover its missed window: {recovery:?}"
        );
        assert_eq!(
            r4.next_state.get("cursors").and_then(|v| v.get("300")),
            Some(&json!("2026-12-18T10:15:00.000Z"))
        );

        srv.abort();
        Ok(())
    }
}
