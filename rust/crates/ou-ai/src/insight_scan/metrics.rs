//! The Metrics product's AI section's detector (Node's `MetricProblemDetector`): high-cardinality
//! metrics, histograms whose buckets do not fit their values, busy services that send no
//! metrics, and busy services that send metrics but none for the requests they handle
//! ([`super::metric_insight`] holds every gate).
//!
//! One look a project an hour, for all four kinds at once, so the same reads serve them:
//!
//! 1. every metric of the hour that ended last, from the hourly rollup the metric table keeps
//!    (`MetricBaselineHourly`): each one's data points by metric and primary entity, and the
//!    metric names with their ids collapsed - cheap whatever the project sends;
//! 2. the ten busiest of them that are the project's own services' - not a host's, a cluster's
//!    or a monitor's - read closely over that hour, by the metric table's own sort key: how many
//!    values each attribute their code sets took, and what their data points are (a histogram's
//!    buckets summed);
//! 3. the services that sent 1,000 or more spans in the hour and no data point of their own,
//!    which the metric catalog (`MetricType`) is asked whether they ever sent a metric - with
//!    their busiest operations;
//! 4. the services that sent 1,000 or more spans in the hour and data points of their own, none
//!    of them a request metric, which the metric catalog is asked whether they ever sent one, and
//!    a sample of whose entry spans says what they serve - with their busiest requests.
//!
//! The catalog is asked about 20 services a look at most for each of the two, the busiest first.
//! Each part is read on its own: one that fails finds nothing, says why in the log, and leaves
//! the others to find what they find. Missing metrics and missing request metrics are only looked
//! for when the hour's metrics were read: without them, every service would seem to send none.
//!
//! Deterministic: no LLM anywhere here. Read as OneUptime with the project pinned, as every
//! detector: the services whose telemetry holds a company AI tool's private chats are left out.
//! The lane's four detectors share the look ([`super::lane_look`]).

use std::collections::{HashMap, HashSet};
use std::future::Future;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    ChParamType, ClickHouseClient, ParamOptions, QueryGuardrailTier, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::lane_look::LaneLook;
use super::metric_insight::{
    build_metric_insight_detail, has_metric_overflow, metric_insight_fingerprint,
    metric_insight_severity, metric_insight_title, metric_insight_window,
    pick_exploded_name_patterns, pick_histogram_reading, pick_metrics_to_read,
    pick_services_missing_metrics, pick_services_missing_request_metrics,
    read_high_cardinality_attributes, read_histogram_buckets, read_served_protocols,
    request_metric_prefixes, MetricAttributeReading, MetricCardinalityShape,
    MetricHighCardinalityReading, MetricHistogramBucketsReading, MetricInsightEvidence,
    MetricInsightKind, MetricInsightWindow, MetricNamePatternReading,
    MetricRequestMetricsCandidate, MetricServedProtocol, MetricServedSpansReading,
    MetricServiceTraffic, MetricShapeReading, MetricTopOperation, MetricVolumeReading,
    METRIC_INSIGHT_IGNORED_ATTRIBUTE_PREFIXES, METRIC_INSIGHT_MAX_CATALOG_READS,
    METRIC_INSIGHT_MAX_FINDINGS_PER_SERVICE, METRIC_INSIGHT_MAX_MISSING_METRICS_SERVICES,
    METRIC_INSIGHT_MAX_MISSING_REQUEST_METRICS_SERVICES, METRIC_INSIGHT_MAX_NAME_PATTERNS,
    METRIC_INSIGHT_MAX_SERVED_SPAN_READS, METRIC_INSIGHT_MIN_ATTRIBUTE_VALUES,
    METRIC_INSIGHT_MIN_DATA_POINTS, METRIC_INSIGHT_MIN_NAME_VARIANTS,
    METRIC_INSIGHT_MIN_SERVICE_SPANS, METRIC_INSIGHT_SENT_METRIC_NAMES,
    METRIC_INSIGHT_SERVED_PROTOCOLS, METRIC_INSIGHT_SERVED_SPAN_SAMPLE_SIZE,
    METRIC_INSIGHT_TOP_OPERATIONS, METRIC_INSIGHT_VALUE_SAMPLE_SIZE, METRIC_NAME_ID_PATTERN,
    METRIC_NAME_ID_PLACEHOLDER, OTEL_METRIC_OVERFLOW_ATTRIBUTE,
};
use super::trace_insight::TraceInsightWindow;
use super::traces::{ClickHouseTraceReads, ServiceSpanHealth, TraceReads};
use super::{clickhouse_time, DetectorContext, InsightCandidate};

/// The rows the hour's metrics are read in, busiest first (`METRIC_INSIGHT_MAX_VOLUME_ROWS`).
pub const METRIC_INSIGHT_MAX_VOLUME_ROWS: usize = 5000;

/// The metrics of the hour whose primary entities are asked whether they are the project's
/// services: the busiest, enough to fill the close reads (`MAX_METRIC_ENTITIES_ASKED`).
const MAX_METRIC_ENTITIES_ASKED: usize = 200;

/// The most rows a close read returns (`INSIGHT_MAX_ROWS`).
const INSIGHT_MAX_ROWS: u32 = 200;

/// The metrics a close read takes at most (`INSIGHT_MAX_METRICS_PER_READ`).
const INSIGHT_MAX_METRICS_PER_READ: usize = 20;

/// How long a read of the lane may run before it stops with an error
/// (`INSIGHT_READ_MAX_EXECUTION_SECONDS`).
const INSIGHT_READ_MAX_EXECUTION_SECONDS: u32 = 45;

/// How long the entry span sample may read (`SERVED_SPAN_SAMPLE_TIME_LIMIT_IN_SECONDS`).
const SERVED_SPAN_SAMPLE_TIME_LIMIT_SECONDS: u32 = 20;

/// What a finding says about a service (`MetricServiceFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricServiceFacts {
    pub id: String,
    pub name: String,
    /// The language its telemetry SDK reported, trimmed; empty when none.
    pub sdk_language: String,
}

/// One metric of one primary entity (`MetricSeriesKey`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MetricSeriesKey {
    pub metric_name: String,
    pub service_id: String,
}

/// One metric's data points of one kind over the window (`MetricShapeRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricShapeRow {
    pub key: MetricSeriesKey,
    pub reading: MetricShapeReading,
}

/// One attribute of one metric over the window (`MetricAttributeCardinalityRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricAttributeCardinalityRow {
    pub key: MetricSeriesKey,
    pub reading: MetricAttributeReading,
}

/// What the look reads (Node's `MetricAggregationService`, `TraceAggregationService`,
/// `MetricTypeService`, `ServiceService` and `LlmConversationPrivacy` reads), each as OneUptime
/// with the project pinned.
#[async_trait]
pub trait MetricReads: Send + Sync {
    /// The project's services whose telemetry holds a company AI tool's private chats,
    /// lower-cased.
    async fn restricted_service_ids(&self, project_id: Uuid) -> Result<HashSet<String>, String>;

    /// Every metric of the hour by its primary entity, busiest first (`getHourlyMetricVolumes`).
    async fn hourly_metric_volumes(
        &self,
        project_id: Uuid,
        hour_start: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<MetricVolumeReading>, String>;

    /// The hour's metric names with their ids collapsed, by primary entity: the patterns that
    /// cover enough names, the most names first (`getMetricNamePatterns`).
    async fn metric_name_patterns(
        &self,
        project_id: Uuid,
        hour_start: DateTime<Utc>,
        min_name_count: f64,
        limit: usize,
    ) -> Result<Vec<MetricNamePatternReading>, String>;

    /// Every service's span counts over the window, busiest first (`getServiceSpanHealth`).
    async fn service_span_health(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
    ) -> Result<Vec<ServiceSpanHealth>, String>;

    /// The services among these ids, by lower-cased id (`readServices`).
    async fn services(
        &self,
        project_id: Uuid,
        service_ids: &[String],
    ) -> Result<HashMap<String, MetricServiceFacts>, String>;

    /// A few metrics over the window, by kind of data point (`getMetricShapes`).
    async fn metric_shapes(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        metrics: &[MetricSeriesKey],
    ) -> Result<Vec<MetricShapeRow>, String>;

    /// A few metrics over the window: how many values each attribute their code sets took,
    /// with a sample of them (`getMetricAttributeCardinality`).
    async fn metric_attribute_cardinality(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        metrics: &[MetricSeriesKey],
        min_value_count: f64,
        sample_size: usize,
    ) -> Result<Vec<MetricAttributeCardinalityRow>, String>;

    /// The units the metric catalog records for these metrics, by name (`readUnits`).
    async fn metric_units(
        &self,
        project_id: Uuid,
        metric_names: &[String],
    ) -> Result<HashMap<String, String>, String>;

    /// Whether the metric catalog records a metric from the service (`hasEverSentMetric`).
    async fn has_ever_sent_metric(
        &self,
        project_id: Uuid,
        service_id: &str,
    ) -> Result<bool, String>;

    /// Whether the metric catalog records a request metric from the service
    /// (`hasEverSentRequestMetric`).
    async fn has_ever_sent_request_metric(
        &self,
        project_id: Uuid,
        service_id: &str,
    ) -> Result<bool, String>;

    /// A sample of the service's entry spans of the window (`getServedSpanSample`).
    async fn served_span_sample(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        service_id: &str,
        sample_size: u32,
    ) -> Result<MetricServedSpansReading, String>;

    /// The service's busiest operations over the window, of these span kinds when any
    /// (`getAnalyticsTable` grouped by name, by count).
    async fn busiest_operations(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        service_id: &str,
        span_kinds: &[&'static str],
        limit: usize,
    ) -> Result<Vec<MetricTopOperation>, String>;
}

fn read_id(id: &str) -> String {
    id.trim().to_lowercase()
}

/// `readPart`: a part of the look that may fail on its own - logged, and nothing found by it.
/// None says it failed, which the parts that depend on it read as "unknown", never as "none".
async fn read_part<T>(
    project_id: Uuid,
    part: &str,
    read: impl Future<Output = Result<T, String>>,
) -> Option<T> {
    match read.await {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::error!(project_id = %project_id, part, error = %error, "MetricProblemDetector: a part of the project's metrics could not be read - continuing without it");
            None
        }
    }
}

/// `buildCandidate`: the insight a finding becomes.
pub fn metric_candidate(
    service_id: &str,
    service_name: &str,
    evidence: &MetricInsightEvidence,
) -> InsightCandidate {
    let kind = evidence.kind.unwrap_or(MetricInsightKind::MissingMetrics);
    InsightCandidate {
        insight_type: kind.insight_type(),
        fingerprint: metric_insight_fingerprint(
            kind,
            service_id,
            evidence.shape,
            evidence.metric_name.as_deref(),
            evidence.name_pattern.as_deref(),
        ),
        title: metric_insight_title(evidence, service_name),
        detail_markdown: build_metric_insight_detail(service_name, evidence),
        severity: metric_insight_severity(evidence),
        evidence: json!({ "metric": evidence.to_json() }),
        service_name: Some(service_name.to_string()),
        resource_id: None,
        telemetry_service_id: Uuid::parse_str(service_id).ok(),
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: evidence.metric_name.clone(),
    }
}

/// `toAttributeEvidence`: a high-cardinality metric's evidence, by an attribute.
pub fn to_attribute_evidence(
    metric: &MetricVolumeReading,
    window: MetricInsightWindow,
    reading: &MetricHighCardinalityReading,
    has_overflow: bool,
    unit: Option<&str>,
) -> MetricInsightEvidence {
    MetricInsightEvidence {
        shape: Some(MetricCardinalityShape::Attribute),
        metric_name: Some(metric.metric_name.clone()),
        data_point_count: Some(metric.data_point_count),
        attribute_key: Some(reading.attribute.key.clone()),
        attribute_value_count: Some(reading.attribute.value_count),
        value_shape: Some(reading.value_shape),
        unit: unit.filter(|unit| !unit.is_empty()).map(str::to_string),
        other_attributes: (!reading.other_attributes.is_empty())
            .then(|| reading.other_attributes.clone()),
        has_overflow: has_overflow.then_some(true),
        ..MetricInsightEvidence::new(
            &read_id(&metric.service_id),
            MetricInsightKind::HighCardinality,
            window,
        )
    }
}

/// `toHistogramEvidence`: a histogram's evidence, when its buckets do not fit its values.
pub fn to_histogram_evidence(
    metric: &MetricVolumeReading,
    window: MetricInsightWindow,
    shape: &MetricShapeReading,
    reading: &MetricHistogramBucketsReading,
    unit: Option<&str>,
) -> MetricInsightEvidence {
    let range = match (shape.min_value, shape.max_value) {
        (Some(min), Some(max)) if max >= min => Some((min, max)),
        _ => None,
    };
    MetricInsightEvidence {
        metric_name: Some(metric.metric_name.clone()),
        data_point_count: Some(metric.data_point_count),
        bucket_problem: Some(reading.problem),
        bucket_share: Some(reading.share),
        value_count: Some(reading.value_count),
        bound_count: Some(reading.bound_count as f64),
        unit: unit.filter(|unit| !unit.is_empty()).map(str::to_string),
        smallest_bound: reading.smallest_bound,
        largest_bound: reading.largest_bound,
        has_default_bounds: reading.has_default_bounds.then_some(true),
        min_value: range.map(|(min, _)| min),
        max_value: range.map(|(_, max)| max),
        ..MetricInsightEvidence::new(
            &read_id(&metric.service_id),
            MetricInsightKind::HistogramBuckets,
            window,
        )
    }
}

/// `toNamePatternEvidence`: metric names with ids in them, one finding per pattern.
pub fn to_name_pattern_evidence(
    pattern: &MetricNamePatternReading,
    window: MetricInsightWindow,
) -> MetricInsightEvidence {
    MetricInsightEvidence {
        shape: Some(MetricCardinalityShape::Name),
        name_pattern: Some(pattern.name_pattern.clone()),
        name_count: Some(pattern.name_count),
        data_point_count: Some(pattern.data_point_count),
        ..MetricInsightEvidence::new(
            &read_id(&pattern.service_id),
            MetricInsightKind::HighCardinality,
            window,
        )
    }
}

/// The operations a finding names: the named ones, the busiest few.
fn top_operations(operations: &[MetricTopOperation]) -> Option<Vec<MetricTopOperation>> {
    let named: Vec<MetricTopOperation> = operations
        .iter()
        .filter(|operation| !operation.name.is_empty())
        .take(METRIC_INSIGHT_TOP_OPERATIONS)
        .cloned()
        .collect();
    (!named.is_empty()).then_some(named)
}

/// `toMissingMetricsEvidence`: a busy service with no metrics.
pub fn to_missing_metrics_evidence(
    traffic: &MetricServiceTraffic,
    window: MetricInsightWindow,
    operations: &[MetricTopOperation],
    sdk_language: Option<&str>,
) -> MetricInsightEvidence {
    MetricInsightEvidence {
        span_count: Some(traffic.span_count),
        failed_span_count: Some(traffic.failed_span_count),
        top_operations: top_operations(operations),
        sdk_language: sdk_language
            .filter(|language| !language.is_empty())
            .map(str::to_string),
        ..MetricInsightEvidence::new(
            &read_id(&traffic.service_id),
            MetricInsightKind::MissingMetrics,
            window,
        )
    }
}

/// `toMissingRequestMetricsEvidence`: a busy service whose metrics hold none for the requests it
/// handles. How many it sent is said only when the hour's read held every metric of the hour.
pub fn to_missing_request_metrics_evidence(
    candidate: &MetricRequestMetricsCandidate,
    window: MetricInsightWindow,
    protocols: &[MetricServedProtocol],
    operations: &[MetricTopOperation],
    is_metrics_read_whole: bool,
    sdk_language: Option<&str>,
) -> MetricInsightEvidence {
    let sent: Vec<String> = candidate
        .metric_names
        .iter()
        .take(METRIC_INSIGHT_SENT_METRIC_NAMES)
        .cloned()
        .collect();
    MetricInsightEvidence {
        span_count: Some(candidate.traffic.span_count),
        failed_span_count: Some(candidate.traffic.failed_span_count),
        served_protocols: Some(protocols.to_vec()),
        sent_metric_names: (!sent.is_empty()).then_some(sent),
        sent_metric_count: (is_metrics_read_whole && candidate.metric_count > 0)
            .then_some(candidate.metric_count as f64),
        top_operations: top_operations(operations),
        sdk_language: sdk_language
            .filter(|language| !language.is_empty())
            .map(str::to_string),
        ..MetricInsightEvidence::new(
            &read_id(&candidate.traffic.service_id),
            MetricInsightKind::MissingRequestMetrics,
            window,
        )
    }
}

/// The findings of a look, at most two a service (`keep`).
struct Kept<'a> {
    services: &'a HashMap<String, MetricServiceFacts>,
    found_by_service: HashMap<String, usize>,
    candidates: Vec<InsightCandidate>,
}

impl Kept<'_> {
    fn keep(&mut self, evidence: &MetricInsightEvidence) {
        let service_id = read_id(&evidence.service_id);
        let found = self.found_by_service.get(&service_id).copied().unwrap_or(0);
        let Some(service) = self.services.get(&service_id) else {
            return;
        };
        if found >= METRIC_INSIGHT_MAX_FINDINGS_PER_SERVICE {
            return;
        }
        self.found_by_service.insert(service_id.clone(), found + 1);
        let name = if service.name.is_empty() {
            "this service"
        } else {
            service.name.as_str()
        };
        self.candidates
            .push(metric_candidate(&service_id, name, evidence));
    }
}

/// `lookNow`: every finding of the four kinds, for the project's metrics now.
pub async fn look_at_metrics(
    reads: &dyn MetricReads,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<InsightCandidate>, String> {
    let window = metric_insight_window(now);
    let excluded: HashSet<String> = reads
        .restricted_service_ids(project_id)
        .await?
        .iter()
        .map(|id| read_id(id))
        .collect();
    let (volumes, patterns, traffic) = tokio::join!(
        read_part(
            project_id,
            "the hour's metrics",
            reads.hourly_metric_volumes(project_id, window.start, METRIC_INSIGHT_MAX_VOLUME_ROWS)
        ),
        read_part(
            project_id,
            "the hour's metric names",
            reads.metric_name_patterns(
                project_id,
                window.start,
                METRIC_INSIGHT_MIN_NAME_VARIANTS,
                METRIC_INSIGHT_MAX_NAME_PATTERNS
            )
        ),
        read_part(
            project_id,
            "the hour's spans",
            reads.service_span_health(project_id, window)
        ),
    );

    // Only the project's services: a host's or a monitor's id is none.
    let mut asked: Vec<String> = Vec::new();
    let mut ask = |id: String| {
        if !id.is_empty() && !asked.contains(&id) {
            asked.push(id);
        }
    };
    for volume in volumes
        .iter()
        .flatten()
        .filter(|reading| reading.data_point_count >= METRIC_INSIGHT_MIN_DATA_POINTS)
        .take(MAX_METRIC_ENTITIES_ASKED)
    {
        ask(read_id(&volume.service_id));
    }
    for pattern in patterns.iter().flatten() {
        ask(read_id(&pattern.service_id));
    }
    for row in traffic.iter().flatten() {
        if row.span_count >= METRIC_INSIGHT_MIN_SERVICE_SPANS {
            ask(read_id(&row.primary_entity_id));
        }
    }
    if asked.is_empty() {
        return Ok(Vec::new());
    }

    let services = reads.services(project_id, &asked).await?;
    let service_ids: HashSet<String> = services.keys().cloned().collect();
    let mut kept = Kept {
        services: &services,
        found_by_service: HashMap::new(),
        candidates: Vec::new(),
    };

    // The busiest metrics, read closely: by an attribute, then by buckets.
    let metrics = pick_metrics_to_read(
        volumes.as_deref().unwrap_or_default(),
        &service_ids,
        &excluded,
    );
    for evidence in read_metrics(reads, project_id, window, &metrics).await {
        kept.keep(&evidence);
    }

    // Metric names with ids in them.
    for pattern in pick_exploded_name_patterns(
        patterns.as_deref().unwrap_or_default(),
        &service_ids,
        &excluded,
    ) {
        kept.keep(&to_name_pattern_evidence(&pattern, window));
    }

    // Busy services with no metrics - only once the hour's metrics were read.
    if let (Some(volumes), Some(traffic)) = (volumes.as_deref(), traffic.as_deref()) {
        let service_traffic: Vec<MetricServiceTraffic> = traffic
            .iter()
            .map(|row| MetricServiceTraffic {
                service_id: row.primary_entity_id.clone(),
                span_count: row.span_count,
                failed_span_count: row.failed_span_count,
            })
            .collect();
        let services_with_metrics: HashSet<String> = volumes
            .iter()
            .map(|reading| read_id(&reading.service_id))
            .chain(
                patterns
                    .iter()
                    .flatten()
                    .map(|reading| read_id(&reading.service_id)),
            )
            .collect();
        let missing = pick_services_missing_metrics(
            &service_traffic,
            &service_ids,
            &services_with_metrics,
            &excluded,
        );
        for evidence in read_missing_metrics(reads, project_id, window, &services, &missing).await {
            kept.keep(&evidence);
        }

        // Busy services whose metrics hold none for the requests they handle.
        let candidates = pick_services_missing_request_metrics(
            &service_traffic,
            &service_ids,
            volumes,
            &excluded,
        );
        for evidence in read_missing_request_metrics(
            reads,
            project_id,
            window,
            &services,
            &candidates,
            volumes.len() < METRIC_INSIGHT_MAX_VOLUME_ROWS,
        )
        .await
        {
            kept.keep(&evidence);
        }
    }

    Ok(kept.candidates)
}

/// What a metric read closely holds (`readMetrics`'s `found`).
struct MetricFound<'a> {
    metric: &'a MetricVolumeReading,
    high_cardinality: Option<MetricHighCardinalityReading>,
    histogram: Option<(MetricShapeReading, MetricHistogramBucketsReading)>,
    has_overflow: bool,
}

/// `readMetrics`: the busiest metrics read closely - each at most one finding, its attribute
/// that took too many values first (it costs the most, and past the SDK's limit its numbers are
/// wrong), else its buckets.
async fn read_metrics(
    reads: &dyn MetricReads,
    project_id: Uuid,
    window: MetricInsightWindow,
    metrics: &[MetricVolumeReading],
) -> Vec<MetricInsightEvidence> {
    if metrics.is_empty() {
        return Vec::new();
    }
    let keys: Vec<MetricSeriesKey> = metrics
        .iter()
        .map(|metric| MetricSeriesKey {
            metric_name: metric.metric_name.clone(),
            service_id: metric.service_id.clone(),
        })
        .collect();
    let (shapes, attributes) = tokio::join!(
        read_part(
            project_id,
            "its busiest metrics",
            reads.metric_shapes(project_id, window, &keys)
        ),
        read_part(
            project_id,
            "its busiest metrics' attributes",
            reads.metric_attribute_cardinality(
                project_id,
                window,
                &keys,
                METRIC_INSIGHT_MIN_ATTRIBUTE_VALUES,
                METRIC_INSIGHT_VALUE_SAMPLE_SIZE
            )
        ),
    );
    let key_of = |key: &MetricSeriesKey| (key.metric_name.clone(), read_id(&key.service_id));
    let mut shapes_by_metric: HashMap<(String, String), Vec<MetricShapeReading>> = HashMap::new();
    for shape in shapes.unwrap_or_default() {
        shapes_by_metric
            .entry(key_of(&shape.key))
            .or_default()
            .push(shape.reading);
    }
    let mut attributes_by_metric: HashMap<(String, String), Vec<MetricAttributeReading>> =
        HashMap::new();
    for attribute in attributes.unwrap_or_default() {
        attributes_by_metric
            .entry(key_of(&attribute.key))
            .or_default()
            .push(attribute.reading);
    }

    let mut found: Vec<MetricFound<'_>> = Vec::new();
    for metric in metrics {
        let key = (metric.metric_name.clone(), read_id(&metric.service_id));
        let metric_shapes = shapes_by_metric.get(&key).cloned().unwrap_or_default();
        let high_cardinality = read_high_cardinality_attributes(
            attributes_by_metric
                .get(&key)
                .map(Vec::as_slice)
                .unwrap_or_default(),
        );
        let histogram = pick_histogram_reading(&metric_shapes).and_then(|shape| {
            read_histogram_buckets(shape).map(|reading| (shape.clone(), reading))
        });
        if high_cardinality.is_none() && histogram.is_none() {
            continue;
        }
        found.push(MetricFound {
            metric,
            high_cardinality,
            histogram,
            has_overflow: has_metric_overflow(&metric_shapes),
        });
    }
    if found.is_empty() {
        return Vec::new();
    }

    let names: Vec<String> = found
        .iter()
        .map(|item| item.metric.metric_name.clone())
        .collect();
    // The units are only said: a catalog that cannot answer leaves them out.
    let units = reads
        .metric_units(project_id, &names)
        .await
        .unwrap_or_else(|error| {
            tracing::debug!(project_id = %project_id, error = %error, "MetricProblemDetector: the units of the project's metrics could not be read; their findings name none");
            HashMap::new()
        });
    found
        .iter()
        .filter_map(|item| {
            let unit = units.get(&item.metric.metric_name).map(String::as_str);
            if let Some(reading) = &item.high_cardinality {
                return Some(to_attribute_evidence(
                    item.metric,
                    window,
                    reading,
                    item.has_overflow,
                    unit,
                ));
            }
            item.histogram.as_ref().map(|(shape, reading)| {
                to_histogram_evidence(item.metric, window, shape, reading, unit)
            })
        })
        .collect()
}

/// `readMissingMetrics`: the busy services that never sent a metric, with their busiest
/// operations. Unknown is not "never": only a catalog that answers "none" files one.
async fn read_missing_metrics(
    reads: &dyn MetricReads,
    project_id: Uuid,
    window: MetricInsightWindow,
    services: &HashMap<String, MetricServiceFacts>,
    traffic: &[MetricServiceTraffic],
) -> Vec<MetricInsightEvidence> {
    let mut found = Vec::new();
    for (catalog_reads, traffic) in traffic.iter().enumerate() {
        if found.len() >= METRIC_INSIGHT_MAX_MISSING_METRICS_SERVICES
            || catalog_reads >= METRIC_INSIGHT_MAX_CATALOG_READS
        {
            break;
        }
        match reads
            .has_ever_sent_metric(project_id, &traffic.service_id)
            .await
        {
            Ok(false) => {}
            Ok(true) => continue,
            Err(error) => {
                tracing::error!(project_id = %project_id, service_id = %traffic.service_id, error = %error, "MetricProblemDetector: the metric catalog could not say whether the service sent metrics; it is not filed as missing them");
                continue;
            }
        }
        let operations = read_part(
            project_id,
            "a service's busiest operations",
            reads.busiest_operations(
                project_id,
                window,
                &traffic.service_id,
                &[],
                METRIC_INSIGHT_TOP_OPERATIONS,
            ),
        )
        .await
        .unwrap_or_default();
        found.push(to_missing_metrics_evidence(
            traffic,
            window,
            &operations,
            services
                .get(&traffic.service_id)
                .map(|service| service.sdk_language.as_str()),
        ));
    }
    found
}

/// `readMissingRequestMetrics`: the busy services that send metrics, but never one for the
/// requests they handle - each asked of the catalog first, then, for the few it says never sent
/// one, a sample of its entry spans says what it serves and its busiest requests are read. A
/// service whose entry spans serve nothing the semantic conventions name a request metric for is
/// passed by.
async fn read_missing_request_metrics(
    reads: &dyn MetricReads,
    project_id: Uuid,
    window: MetricInsightWindow,
    services: &HashMap<String, MetricServiceFacts>,
    candidates: &[MetricRequestMetricsCandidate],
    is_metrics_read_whole: bool,
) -> Vec<MetricInsightEvidence> {
    let mut found = Vec::new();
    let mut span_reads = 0;
    for (catalog_reads, candidate) in candidates.iter().enumerate() {
        if found.len() >= METRIC_INSIGHT_MAX_MISSING_REQUEST_METRICS_SERVICES
            || span_reads >= METRIC_INSIGHT_MAX_SERVED_SPAN_READS
            || catalog_reads >= METRIC_INSIGHT_MAX_CATALOG_READS
        {
            break;
        }
        let service_id = &candidate.traffic.service_id;
        match reads
            .has_ever_sent_request_metric(project_id, service_id)
            .await
        {
            Ok(false) => {}
            Ok(true) => continue,
            Err(error) => {
                tracing::error!(project_id = %project_id, service_id = %service_id, error = %error, "MetricProblemDetector: the metric catalog could not say whether the service sent request metrics; it is not filed as missing them");
                continue;
            }
        }
        span_reads += 1;
        let served = read_part(
            project_id,
            "a service's entry spans",
            reads.served_span_sample(
                project_id,
                window,
                service_id,
                METRIC_INSIGHT_SERVED_SPAN_SAMPLE_SIZE,
            ),
        )
        .await;
        let protocols = read_served_protocols(served.as_ref());
        if protocols.is_empty() {
            continue;
        }
        // Its busiest requests: the entry spans of the kinds it serves.
        let mut kinds: Vec<&'static str> = Vec::new();
        for protocol in &protocols {
            let (kind, _) = protocol.served_span();
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        let operations = read_part(
            project_id,
            "a service's busiest requests",
            reads.busiest_operations(
                project_id,
                window,
                service_id,
                &kinds,
                METRIC_INSIGHT_TOP_OPERATIONS,
            ),
        )
        .await
        .unwrap_or_default();
        found.push(to_missing_request_metrics_evidence(
            candidate,
            window,
            &protocols,
            &operations,
            is_metrics_read_whole,
            services
                .get(service_id)
                .map(|service| service.sdk_language.as_str()),
        ));
    }
    found
}

/// The Metrics lane's look (`MetricProblemDetector.look`), shared by its four detectors.
#[derive(Debug, Clone, Copy)]
pub struct MetricLook;

#[async_trait]
impl LaneLook for MetricLook {
    fn name(&self) -> &'static str {
        "MetricProblemDetector"
    }

    async fn look(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let reads = ClickHouseMetricReads {
            pool: ctx.pool,
            clickhouse,
        };
        look_at_metrics(&reads, ctx.project_id, ctx.now).await
    }
}

/// The look's reads on the server's ClickHouse and Postgres.
#[derive(Clone, Copy)]
pub struct ClickHouseMetricReads<'a> {
    /// The server's database.
    pub pool: &'a PgPool,
    /// The telemetry database.
    pub clickhouse: &'a ClickHouseClient,
}

/// The reads are services, not data: nothing of them is printed.
impl std::fmt::Debug for ClickHouseMetricReads<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseMetricReads")
            .finish_non_exhaustive()
    }
}

/// A JSON value as JavaScript's `Number()` reads it.
fn js_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse().unwrap_or(f64::NAN)
            }
        }
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// `Number(row[key] || 0)`.
fn number(row: &Value, key: &str) -> f64 {
    row.get(key).map_or(0.0, js_number)
}

/// `String(row[key] || "")`.
fn text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `toNumberOrNull`.
fn number_or_none(row: &Value, key: &str) -> Option<f64> {
    match row.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(js_number(value)).filter(|number| number.is_finite()),
    }
}

/// `toNumberList`.
fn numbers(row: &Value, key: &str) -> Vec<f64> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().map(js_number).collect())
        .unwrap_or_default()
}

/// `toMetricVolumes`.
pub fn to_metric_volumes(rows: &[Value]) -> Vec<MetricVolumeReading> {
    rows.iter()
        .map(|row| MetricVolumeReading {
            metric_name: text(row, "name"),
            service_id: read_id(&text(row, "primaryEntityId")),
            data_point_count: number(row, "points"),
        })
        .filter(|reading| {
            !reading.metric_name.is_empty()
                && !reading.service_id.is_empty()
                && reading.data_point_count.is_finite()
        })
        .collect()
}

/// `toMetricNamePatterns`.
pub fn to_metric_name_patterns(rows: &[Value]) -> Vec<MetricNamePatternReading> {
    rows.iter()
        .map(|row| MetricNamePatternReading {
            service_id: read_id(&text(row, "primaryEntityId")),
            name_pattern: text(row, "namePattern"),
            name_count: number(row, "nameCount"),
            data_point_count: number(row, "points"),
        })
        .filter(|reading| {
            !reading.service_id.is_empty()
                && !reading.name_pattern.is_empty()
                && reading.name_count.is_finite()
        })
        .collect()
}

/// `toMetricShapes`.
pub fn to_metric_shapes(rows: &[Value]) -> Vec<MetricShapeRow> {
    rows.iter()
        .map(|row| MetricShapeRow {
            key: MetricSeriesKey {
                metric_name: text(row, "name"),
                service_id: read_id(&text(row, "primaryEntityId")),
            },
            reading: MetricShapeReading {
                point_type: text(row, "pointType"),
                temporality: text(row, "temporality"),
                bounds: numbers(row, "bounds"),
                bucket_counts: numbers(row, "buckets"),
                count_sum: number(row, "countSum"),
                count_max: number(row, "countMax"),
                min_value: number_or_none(row, "minValue"),
                max_value: number_or_none(row, "maxValue"),
                data_point_count: number(row, "points"),
                overflow_data_point_count: number(row, "overflowPoints"),
            },
        })
        .filter(|row| !row.key.metric_name.is_empty() && !row.key.service_id.is_empty())
        .collect()
}

/// `toAttributeCardinality`.
pub fn to_attribute_cardinality(rows: &[Value]) -> Vec<MetricAttributeCardinalityRow> {
    rows.iter()
        .map(|row| MetricAttributeCardinalityRow {
            key: MetricSeriesKey {
                metric_name: text(row, "name"),
                service_id: read_id(&text(row, "primaryEntityId")),
            },
            reading: MetricAttributeReading {
                key: text(row, "key"),
                value_count: number(row, "valueCount"),
                sample_values: row
                    .get("sampleValues")
                    .and_then(Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .map(|value| match value {
                                Value::String(text) => text.clone(),
                                Value::Null => String::new(),
                                other => other.to_string(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
        })
        .filter(|row| {
            !row.key.metric_name.is_empty()
                && !row.key.service_id.is_empty()
                && !row.reading.key.is_empty()
        })
        .collect()
}

/// `toServedSpanSample`.
pub fn to_served_span_sample(row: &Value) -> MetricServedSpansReading {
    let count = |key: &str| {
        let value = number(row, key);
        if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        }
    };
    MetricServedSpansReading {
        sampled_span_count: count("sampled"),
        http_server_span_count: count(served_span_alias(MetricServedProtocol::Http)),
        rpc_server_span_count: count(served_span_alias(MetricServedProtocol::Rpc)),
        messaging_consumer_span_count: count(served_span_alias(MetricServedProtocol::Messaging)),
    }
}

/// Each protocol's count, as the sample's statement names it (`SERVED_SPAN_ALIASES`).
const fn served_span_alias(protocol: MetricServedProtocol) -> &'static str {
    match protocol {
        MetricServedProtocol::Http => "http_server",
        MetricServedProtocol::Rpc => "rpc_server",
        MetricServedProtocol::Messaging => "messaging_consumer",
    }
}

/// `toMetricKeys`: the metrics a close read takes, at most twenty.
fn to_metric_keys(metrics: &[MetricSeriesKey]) -> Vec<&MetricSeriesKey> {
    metrics
        .iter()
        .filter(|metric| !metric.metric_name.is_empty() && !metric.service_id.is_empty())
        .take(INSIGHT_MAX_METRICS_PER_READ)
        .collect()
}

/// `appendHourCell`: the hourly rollup's one cell for the hour - the same day and hour-of-week
/// expressions its materialized view writes, worked out by ClickHouse from the hour's start.
fn push_hour_cell(statement: &mut Statement, hour_start: DateTime<Utc>) {
    let at = clickhouse_time(hour_start);
    statement
        .push_sql(" AND day = toDate(")
        .push_param(ChParamType::DateTime64, at.clone())
        .push_sql(") AND hourOfWeek = toUInt8((toDayOfWeek(")
        .push_param(ChParamType::DateTime64, at.clone())
        .push_sql(", 1) - 1) * 24 + toHour(")
        .push_param(ChParamType::DateTime64, at)
        .push_sql("))");
}

/// `appendMetricKeys`: exactly these metrics, by the sort key's prefix.
fn push_metric_keys(statement: &mut Statement, metrics: &[&MetricSeriesKey]) {
    statement.push_sql(" AND (");
    for (index, metric) in metrics.iter().enumerate() {
        if index > 0 {
            statement.push_sql(" OR ");
        }
        statement
            .push_sql("(name = ")
            .push_text_param(&metric.metric_name, ParamOptions::plain())
            .push_sql(" AND primaryEntityId = ")
            .push_text_param(&metric.service_id, ParamOptions::plain())
            .push_sql(")");
    }
    statement.push_sql(")");
}

/// `appendWindow`: the window, half-open, and rows still within their retention.
fn push_window(statement: &mut Statement, window: MetricInsightWindow) {
    statement
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
        .push_sql(" AND time < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
        // Rows past their retention stay on disk until the midnight after it.
        .push_sql(" AND retentionDate >= now()");
}

/// `appendInsightReadSettings`: an interactive read that stops with an error at its time limit.
fn insight_read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(INSIGHT_READ_MAX_EXECUTION_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        tier: Some(QueryGuardrailTier::Interactive),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

/// `escapeLikePattern`: LIKE's own characters as themselves.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

impl ClickHouseMetricReads<'_> {
    fn traces(&self) -> ClickHouseTraceReads<'_> {
        ClickHouseTraceReads {
            pool: self.pool,
            clickhouse: self.clickhouse,
        }
    }

    async fn rows(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_json_values(statement, settings)
            .await
            .map_err(|error| error.to_string())
    }
}

#[async_trait]
impl MetricReads for ClickHouseMetricReads<'_> {
    async fn restricted_service_ids(&self, project_id: Uuid) -> Result<HashSet<String>, String> {
        TraceReads::restricted_service_ids(&self.traces(), project_id).await
    }

    async fn hourly_metric_volumes(
        &self,
        project_id: Uuid,
        hour_start: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<MetricVolumeReading>, String> {
        let mut statement = Statement::new();
        statement
            .push_sql("SELECT name, primaryEntityId, countMerge(sampleCountState) AS points FROM MetricBaselineHourly WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string());
        push_hour_cell(&mut statement, hour_start);
        statement
            .push_sql(" GROUP BY name, primaryEntityId ORDER BY points DESC, name ASC, primaryEntityId ASC LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        Ok(to_metric_volumes(
            &self.rows(&statement, &insight_read_settings()).await?,
        ))
    }

    async fn metric_name_patterns(
        &self,
        project_id: Uuid,
        hour_start: DateTime<Utc>,
        min_name_count: f64,
        limit: usize,
    ) -> Result<Vec<MetricNamePatternReading>, String> {
        let mut statement = Statement::new();
        statement
            .push_sql("SELECT primaryEntityId, namePattern, uniqExact(name) AS nameCount, sum(points) AS points FROM (SELECT name, primaryEntityId, replaceRegexpAll(name, ")
            .push_text_param(METRIC_NAME_ID_PATTERN, ParamOptions::plain())
            .push_sql(", ")
            .push_text_param(METRIC_NAME_ID_PLACEHOLDER, ParamOptions::plain())
            .push_sql(") AS namePattern, countMerge(sampleCountState) AS points FROM MetricBaselineHourly WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string());
        push_hour_cell(&mut statement, hour_start);
        statement
            .push_sql(" GROUP BY name, primaryEntityId) WHERE position(namePattern, ")
            .push_text_param(METRIC_NAME_ID_PLACEHOLDER, ParamOptions::plain())
            .push_sql(") > 0 GROUP BY primaryEntityId, namePattern HAVING nameCount >= ")
            .push_param(
                ChParamType::UInt64,
                format!("{}", min_name_count.max(0.0) as u64),
            )
            .push_sql(" ORDER BY nameCount DESC, namePattern ASC, primaryEntityId ASC LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        Ok(to_metric_name_patterns(
            &self.rows(&statement, &insight_read_settings()).await?,
        ))
    }

    async fn service_span_health(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
    ) -> Result<Vec<ServiceSpanHealth>, String> {
        self.traces()
            .service_span_health(
                project_id,
                TraceInsightWindow {
                    start: window.start,
                    end: window.end,
                },
            )
            .await
    }

    async fn services(
        &self,
        project_id: Uuid,
        service_ids: &[String],
    ) -> Result<HashMap<String, MetricServiceFacts>, String> {
        let mut ids: Vec<Uuid> = Vec::new();
        for id in service_ids {
            if let Ok(id) = Uuid::parse_str(&read_id(id)) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "telemetrySdkLanguage" FROM "Service"
                WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let mut services = HashMap::new();
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(|error| error.to_string())?;
            let name: Option<String> = row.try_get("name").map_err(|error| error.to_string())?;
            let language: Option<String> = row
                .try_get("telemetrySdkLanguage")
                .map_err(|error| error.to_string())?;
            let id = id.to_string();
            services.insert(
                id.clone(),
                MetricServiceFacts {
                    id,
                    name: name.unwrap_or_default(),
                    sdk_language: language.unwrap_or_default().trim().to_string(),
                },
            );
        }
        Ok(services)
    }

    async fn metric_shapes(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        metrics: &[MetricSeriesKey],
    ) -> Result<Vec<MetricShapeRow>, String> {
        let keys = to_metric_keys(metrics);
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = Statement::new();
        statement
            .push_sql("SELECT name, primaryEntityId, ifNull(metricPointType, '') AS pointType, ifNull(aggregationTemporality, '') AS temporality, explicitBounds AS bounds, sumForEach(bucketCounts) AS buckets, sum(ifNull(count, 0)) AS countSum, max(ifNull(count, 0)) AS countMax, min(min) AS minValue, max(max) AS maxValue, count() AS points, countIf(has(attributeKeys, ")
            .push_text_param(OTEL_METRIC_OVERFLOW_ATTRIBUTE, ParamOptions::plain())
            .push_sql(")) AS overflowPoints FROM MetricItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string());
        push_metric_keys(&mut statement, &keys);
        push_window(&mut statement, window);
        statement
            .push_sql(" GROUP BY name, primaryEntityId, pointType, temporality, bounds ORDER BY points DESC, name ASC, primaryEntityId ASC LIMIT ")
            .push_param(ChParamType::UInt64, INSIGHT_MAX_ROWS.to_string());
        Ok(to_metric_shapes(
            &self.rows(&statement, &insight_read_settings()).await?,
        ))
    }

    async fn metric_attribute_cardinality(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        metrics: &[MetricSeriesKey],
        min_value_count: f64,
        sample_size: usize,
    ) -> Result<Vec<MetricAttributeCardinalityRow>, String> {
        let keys = to_metric_keys(metrics);
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        // A count the code chose, never a caller's: written into the SQL.
        let sample_size = sample_size.clamp(1, 1000);
        let mut statement = Statement::new();
        statement.push_sql(&format!(
            "SELECT name, primaryEntityId, key, uniq(attributes[key]) AS valueCount, groupUniqArray({sample_size})(attributes[key]) AS sampleValues FROM MetricItemV3 ARRAY JOIN arrayFilter(k -> NOT ("
        ));
        for (index, prefix) in METRIC_INSIGHT_IGNORED_ATTRIBUTE_PREFIXES.iter().enumerate() {
            if index > 0 {
                statement.push_sql(" OR ");
            }
            statement
                .push_sql("startsWith(k, ")
                .push_text_param(prefix, ParamOptions::plain())
                .push_sql(")");
        }
        statement
            .push_sql(" OR k = ")
            .push_text_param(OTEL_METRIC_OVERFLOW_ATTRIBUTE, ParamOptions::plain())
            .push_sql("), attributeKeys) AS key WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string());
        push_metric_keys(&mut statement, &keys);
        push_window(&mut statement, window);
        statement
            .push_sql(" GROUP BY name, primaryEntityId, key HAVING valueCount >= ")
            .push_param(
                ChParamType::UInt64,
                format!("{}", min_value_count.max(0.0) as u64),
            )
            .push_sql(" ORDER BY valueCount DESC, name ASC, primaryEntityId ASC, key ASC LIMIT ")
            .push_param(ChParamType::UInt64, INSIGHT_MAX_ROWS.to_string());
        Ok(to_attribute_cardinality(
            &self.rows(&statement, &insight_read_settings()).await?,
        ))
    }

    async fn metric_units(
        &self,
        project_id: Uuid,
        metric_names: &[String],
    ) -> Result<HashMap<String, String>, String> {
        let mut names: Vec<String> = Vec::new();
        for name in metric_names {
            if !name.is_empty() && !names.contains(name) {
                names.push(name.clone());
            }
        }
        if names.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"SELECT "name", "unit" FROM "MetricType"
                WHERE "projectId" = $1 AND "name" = ANY($2) AND "deletedAt" IS NULL
                LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&names)
        .bind(i64::try_from(names.len()).unwrap_or(i64::MAX))
        .fetch_all(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let mut units = HashMap::new();
        for row in rows {
            let name: Option<String> = row.try_get("name").map_err(|error| error.to_string())?;
            let unit: Option<String> = row.try_get("unit").map_err(|error| error.to_string())?;
            let unit = unit.unwrap_or_default().trim().to_string();
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                if !unit.is_empty() {
                    units.insert(name, unit);
                }
            }
        }
        Ok(units)
    }

    async fn has_ever_sent_metric(
        &self,
        project_id: Uuid,
        service_id: &str,
    ) -> Result<bool, String> {
        let service_id = Uuid::parse_str(service_id).map_err(|error| error.to_string())?;
        let row = sqlx::query(
            r#"SELECT 1 FROM "MetricType" m
                WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
                  AND EXISTS (SELECT 1 FROM "MetricTypeService" j
                               WHERE j."metricTypeId" = m."_id" AND j."serviceId" = $2)
                LIMIT 1"#,
        )
        .bind(project_id)
        .bind(service_id)
        .fetch_optional(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        Ok(row.is_some())
    }

    async fn has_ever_sent_request_metric(
        &self,
        project_id: Uuid,
        service_id: &str,
    ) -> Result<bool, String> {
        let service_id = Uuid::parse_str(service_id).map_err(|error| error.to_string())?;
        // `QueryHelper.startsWithAnyOf`: the name, lower-cased, starts with any prefix.
        let patterns: Vec<String> = request_metric_prefixes()
            .iter()
            .map(|prefix| format!("{}%", escape_like(prefix.trim())))
            .collect();
        let row = sqlx::query(
            r#"SELECT 1 FROM "MetricType" m
                WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
                  AND EXISTS (SELECT 1 FROM "MetricTypeService" j
                               WHERE j."metricTypeId" = m."_id" AND j."serviceId" = $2)
                  AND LOWER(m."name") LIKE ANY($3)
                LIMIT 1"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(&patterns)
        .fetch_optional(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        Ok(row.is_some())
    }

    async fn served_span_sample(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        service_id: &str,
        sample_size: u32,
    ) -> Result<MetricServedSpansReading, String> {
        let mut statement = Statement::new();
        statement.push_sql("SELECT count() AS sampled");
        let mut kinds: Vec<&'static str> = Vec::new();
        for protocol in METRIC_INSIGHT_SERVED_PROTOCOLS {
            let (kind, keys) = protocol.served_span();
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
            // The kind is the code's own, one of two: never a caller's.
            statement.push_sql(&format!(", countIf(kind = '{kind}' AND ("));
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    statement.push_sql(" OR ");
                }
                statement
                    .push_sql("has(attributeKeys, ")
                    .push_text_param(key, ParamOptions::plain())
                    .push_sql(")");
            }
            statement.push_sql(&format!(")) AS {}", served_span_alias(protocol)));
        }
        statement
            .push_sql(" FROM (SELECT kind, attributeKeys FROM SpanItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
            .push_sql(" AND startTime < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
            .push_sql(&format!(
                " AND kind IN ({})",
                kinds
                    .iter()
                    .map(|kind| format!("'{kind}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .push_sql(" AND primaryEntityId IN (")
            .push_param(ChParamType::String, service_id)
            .push_sql(") AND retentionDate >= now() LIMIT ")
            .push_param(ChParamType::UInt64, sample_size.to_string())
            .push_sql(")");
        let settings = QuerySettings {
            max_execution_time_secs: Some(SERVED_SPAN_SAMPLE_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            bound_scan_memory: true,
            ..QuerySettings::default()
        };
        let rows = self.rows(&statement, &settings).await?;
        Ok(to_served_span_sample(rows.first().unwrap_or(&Value::Null)))
    }

    async fn busiest_operations(
        &self,
        project_id: Uuid,
        window: MetricInsightWindow,
        service_id: &str,
        span_kinds: &[&'static str],
        limit: usize,
    ) -> Result<Vec<MetricTopOperation>, String> {
        // The trace table's statement grouped by the span's name, by count: a name is selected
        // under an alias no column of a span has (#12543).
        let mut statement = Statement::new();
        statement
            .push_sql("SELECT count() AS cnt, toString(name) AS dim_0_name FROM SpanItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
            .push_sql(" AND startTime <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
            .push_sql(" AND retentionDate >= now() AND primaryEntityId IN (")
            .push_param(ChParamType::String, service_id)
            .push_sql(")");
        if !span_kinds.is_empty() {
            statement.push_sql(" AND kind IN (");
            for (index, kind) in span_kinds.iter().enumerate() {
                if index > 0 {
                    statement.push_sql(", ");
                }
                statement.push_text_param(kind, ParamOptions::plain());
            }
            statement.push_sql(")");
        }
        statement
            .push_sql(" GROUP BY dim_0_name ORDER BY cnt DESC LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        let rows = self.rows(&statement, &insight_read_settings()).await?;
        Ok(rows
            .iter()
            .map(|row| MetricTopOperation {
                name: text(row, "dim_0_name"),
                span_count: number(row, "cnt"),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use parking_lot::Mutex;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    use crate::insight_scan::metric_insight::{
        MetricAttributeEvidence, MetricBucketProblem, MetricValueShape,
    };

    const CHECKOUT: &str = "00000000-0000-0000-0000-00000000000a";
    const PAYMENTS: &str = "00000000-0000-0000-0000-00000000000b";
    const EDGE: &str = "00000000-0000-0000-0000-00000000000c";
    const PRIVATE: &str = "00000000-0000-0000-0000-00000000000d";
    const HOST: &str = "host-1";

    #[derive(Default)]
    struct Stub {
        volumes: Vec<MetricVolumeReading>,
        patterns: Vec<MetricNamePatternReading>,
        traffic: Vec<ServiceSpanHealth>,
        shapes: Vec<MetricShapeRow>,
        attributes: Vec<MetricAttributeCardinalityRow>,
        sent_metrics: HashSet<String>,
        sent_request_metrics: HashSet<String>,
        served: HashMap<String, MetricServedSpansReading>,
        operations: HashMap<String, Vec<MetricTopOperation>>,
        broken_volumes: bool,
        broken_catalog: HashSet<String>,
        read: Mutex<Vec<String>>,
    }

    impl Stub {
        fn note(&self, what: String) {
            self.read.lock().push(what);
        }
    }

    #[async_trait]
    impl MetricReads for Stub {
        async fn restricted_service_ids(
            &self,
            _project_id: Uuid,
        ) -> Result<HashSet<String>, String> {
            Ok([PRIVATE.to_string()].into_iter().collect())
        }

        async fn hourly_metric_volumes(
            &self,
            _project_id: Uuid,
            _hour_start: DateTime<Utc>,
            _limit: usize,
        ) -> Result<Vec<MetricVolumeReading>, String> {
            if self.broken_volumes {
                return Err("too slow".to_string());
            }
            Ok(self.volumes.clone())
        }

        async fn metric_name_patterns(
            &self,
            _project_id: Uuid,
            _hour_start: DateTime<Utc>,
            _min_name_count: f64,
            _limit: usize,
        ) -> Result<Vec<MetricNamePatternReading>, String> {
            Ok(self.patterns.clone())
        }

        async fn service_span_health(
            &self,
            _project_id: Uuid,
            _window: MetricInsightWindow,
        ) -> Result<Vec<ServiceSpanHealth>, String> {
            Ok(self.traffic.clone())
        }

        async fn services(
            &self,
            _project_id: Uuid,
            service_ids: &[String],
        ) -> Result<HashMap<String, MetricServiceFacts>, String> {
            let known = [
                (CHECKOUT, "checkout", "nodejs"),
                (PAYMENTS, "payments", ""),
                (EDGE, "edge", "go"),
                (PRIVATE, "private", ""),
            ];
            Ok(known
                .iter()
                .filter(|(id, _, _)| service_ids.iter().any(|asked| asked == id))
                .map(|(id, name, language)| {
                    (
                        (*id).to_string(),
                        MetricServiceFacts {
                            id: (*id).to_string(),
                            name: (*name).to_string(),
                            sdk_language: (*language).to_string(),
                        },
                    )
                })
                .collect())
        }

        async fn metric_shapes(
            &self,
            _project_id: Uuid,
            _window: MetricInsightWindow,
            metrics: &[MetricSeriesKey],
        ) -> Result<Vec<MetricShapeRow>, String> {
            self.note(format!("shapes:{}", metrics.len()));
            Ok(self.shapes.clone())
        }

        async fn metric_attribute_cardinality(
            &self,
            _project_id: Uuid,
            _window: MetricInsightWindow,
            _metrics: &[MetricSeriesKey],
            _min_value_count: f64,
            _sample_size: usize,
        ) -> Result<Vec<MetricAttributeCardinalityRow>, String> {
            Ok(self.attributes.clone())
        }

        async fn metric_units(
            &self,
            _project_id: Uuid,
            _metric_names: &[String],
        ) -> Result<HashMap<String, String>, String> {
            Ok([("http.client.duration".to_string(), "ms".to_string())]
                .into_iter()
                .collect())
        }

        async fn has_ever_sent_metric(
            &self,
            _project_id: Uuid,
            service_id: &str,
        ) -> Result<bool, String> {
            self.note(format!("catalog:{service_id}"));
            if self.broken_catalog.contains(service_id) {
                return Err("down".to_string());
            }
            Ok(self.sent_metrics.contains(service_id))
        }

        async fn has_ever_sent_request_metric(
            &self,
            _project_id: Uuid,
            service_id: &str,
        ) -> Result<bool, String> {
            self.note(format!("request-catalog:{service_id}"));
            Ok(self.sent_request_metrics.contains(service_id))
        }

        async fn served_span_sample(
            &self,
            _project_id: Uuid,
            _window: MetricInsightWindow,
            service_id: &str,
            _sample_size: u32,
        ) -> Result<MetricServedSpansReading, String> {
            self.note(format!("served:{service_id}"));
            Ok(self.served.get(service_id).copied().unwrap_or_default())
        }

        async fn busiest_operations(
            &self,
            _project_id: Uuid,
            _window: MetricInsightWindow,
            service_id: &str,
            span_kinds: &[&'static str],
            _limit: usize,
        ) -> Result<Vec<MetricTopOperation>, String> {
            self.note(format!("operations:{service_id}:{}", span_kinds.join(",")));
            Ok(self.operations.get(service_id).cloned().unwrap_or_default())
        }
    }

    fn volume(name: &str, service: &str, points: f64) -> MetricVolumeReading {
        MetricVolumeReading {
            metric_name: name.to_string(),
            service_id: service.to_string(),
            data_point_count: points,
        }
    }

    fn health(service: &str, spans: f64, failed: f64) -> ServiceSpanHealth {
        ServiceSpanHealth {
            primary_entity_id: service.to_string(),
            span_count: spans,
            failed_span_count: failed,
            root_span_count: 0.0,
        }
    }

    fn key(name: &str, service: &str) -> MetricSeriesKey {
        MetricSeriesKey {
            metric_name: name.to_string(),
            service_id: service.to_string(),
        }
    }

    fn now() -> DateTime<Utc> {
        "2026-12-18T10:05:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap_or_default()
    }

    fn stub() -> Stub {
        let mut stub = Stub {
            volumes: vec![
                volume("http.client.duration", CHECKOUT, 50_000.0),
                volume("orders.placed", CHECKOUT, 20_000.0),
                volume("queue.depth", PAYMENTS, 9_000.0),
                volume("cpu.usage", HOST, 90_000.0),
                volume("leaked", PRIVATE, 90_000.0),
            ],
            patterns: vec![MetricNamePatternReading {
                service_id: PAYMENTS.to_string(),
                name_pattern: "job.{id}.duration".to_string(),
                name_count: 640.0,
                data_point_count: 6_400.0,
            }],
            traffic: vec![
                health(EDGE, 9_000.0, 40.0),
                health(PAYMENTS, 5_000.0, 10.0),
                health(CHECKOUT, 4_000.0, 0.0),
                health(PRIVATE, 50_000.0, 0.0),
            ],
            shapes: vec![MetricShapeRow {
                key: key("orders.placed", CHECKOUT),
                reading: MetricShapeReading {
                    point_type: "Histogram".to_string(),
                    temporality: "Delta".to_string(),
                    bounds: vec![
                        0.0, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0, 250.0, 500.0, 750.0, 1000.0,
                        2500.0, 5000.0, 7500.0, 10_000.0,
                    ],
                    bucket_counts: {
                        let mut counts = vec![0.0; 16];
                        counts[1] = 19_000.0;
                        counts[2] = 1_000.0;
                        counts
                    },
                    count_sum: 20_000.0,
                    count_max: 40.0,
                    min_value: Some(0.002),
                    max_value: Some(4.5),
                    data_point_count: 20_000.0,
                    overflow_data_point_count: 0.0,
                },
            }],
            attributes: vec![MetricAttributeCardinalityRow {
                key: key("http.client.duration", CHECKOUT),
                reading: MetricAttributeReading {
                    key: "user.id".to_string(),
                    value_count: 12_000.0,
                    sample_values: (0..100).map(|index| format!("{}", 1000 + index)).collect(),
                },
            }],
            ..Stub::default()
        };
        stub.operations.insert(
            EDGE.to_string(),
            vec![
                MetricTopOperation {
                    name: "GET /orders".to_string(),
                    span_count: 2_000.0,
                },
                MetricTopOperation {
                    name: String::new(),
                    span_count: 900.0,
                },
            ],
        );
        stub.served.insert(
            PAYMENTS.to_string(),
            MetricServedSpansReading {
                sampled_span_count: 1000.0,
                http_server_span_count: 600.0,
                rpc_server_span_count: 0.0,
                messaging_consumer_span_count: 300.0,
            },
        );
        stub.served.insert(
            CHECKOUT.to_string(),
            MetricServedSpansReading {
                sampled_span_count: 1000.0,
                http_server_span_count: 40.0,
                ..MetricServedSpansReading::default()
            },
        );
        stub
    }

    #[tokio::test]
    async fn one_look_files_the_four_kinds_of_the_project_own_services() -> TestResult {
        let reads = stub();
        let found = look_at_metrics(&reads, Uuid::nil(), now()).await?;
        let titles: Vec<(&str, &str)> = found
            .iter()
            .map(|candidate| (candidate.insight_type, candidate.title.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                (
                    "MetricHighCardinality",
                    "http.client.duration in checkout records 12,000 different user.id values an hour"
                ),
                (
                    "MetricHistogramBuckets",
                    "orders.placed in checkout puts 95% of its values in its smallest bucket"
                ),
                (
                    "MetricHighCardinality",
                    "payments sends 640 metrics named like job.{id}.duration"
                ),
                ("MetricMissingMetrics", "edge sends traces but no metrics"),
                (
                    "MetricMissingRequestMetrics",
                    "payments sends no metrics for the HTTP requests and messages it handles"
                ),
            ]
        );

        let attribute = &found[0];
        assert_eq!(attribute.severity, "High");
        assert_eq!(
            attribute.fingerprint,
            format!("metric-high-cardinality:{CHECKOUT}:attribute:http.client.duration")
        );
        assert_eq!(
            attribute.metric_name.as_deref(),
            Some("http.client.duration")
        );
        assert_eq!(attribute.evidence["metric"]["unit"], "ms");
        assert_eq!(attribute.evidence["metric"]["valueShape"], "Number");
        assert_eq!(
            attribute.telemetry_service_id,
            Some(Uuid::parse_str(CHECKOUT)?)
        );

        let histogram = &found[1].evidence["metric"];
        assert_eq!(histogram["bucketProblem"], "BelowSmallestBucket");
        assert_eq!(histogram["bucketShare"], 95);
        assert_eq!(histogram["valueCount"], 20_000);
        assert_eq!(histogram["smallestBound"], 5);
        assert_eq!(histogram["hasDefaultBounds"], true);
        assert_eq!(histogram["minValue"], 0.002);
        assert!(histogram.get("unit").is_none());
        assert_eq!(found[1].severity, "Medium");

        let missing = &found[3].evidence["metric"];
        assert_eq!(missing["spanCount"], 9_000);
        assert_eq!(missing["failedSpanCount"], 40);
        assert_eq!(
            missing["topOperations"],
            json!([{ "name": "GET /orders", "spanCount": 2000 }])
        );
        assert_eq!(missing["sdkLanguage"], "go");
        assert_eq!(found[3].severity, "Low");
        assert_eq!(
            found[3].fingerprint,
            format!("metric-missing-metrics:{EDGE}")
        );

        let request = &found[4].evidence["metric"];
        assert_eq!(request["servedProtocols"], json!(["Http", "Messaging"]));
        assert_eq!(request["sentMetricNames"], json!(["queue.depth"]));
        assert_eq!(request["sentMetricCount"], 1);
        assert!(request.get("sdkLanguage").is_none());

        // Nothing of the host's, nor of the service whose telemetry holds private chats.
        assert!(found
            .iter()
            .all(|candidate| !candidate.fingerprint.contains(PRIVATE)
                && !candidate.fingerprint.contains(HOST)));
        let read = reads.read.lock().clone();
        // Checkout sends metrics: only the busy services without any are asked of the catalog;
        // checkout's entry spans serve too few requests of any kind to name a request metric.
        assert!(read.contains(&format!("catalog:{EDGE}")));
        assert!(!read.contains(&format!("catalog:{CHECKOUT}")));
        assert!(read.contains(&format!("served:{CHECKOUT}")));
        assert!(read.contains(&format!(
            "operations:{PAYMENTS}:SPAN_KIND_SERVER,SPAN_KIND_CONSUMER"
        )));
        assert!(!read.contains(&format!("operations:{CHECKOUT}:SPAN_KIND_SERVER")));
        assert!(read.contains(&format!("operations:{EDGE}:")));
        Ok(())
    }

    #[tokio::test]
    async fn a_service_keeps_two_findings_a_look_and_unknown_is_never_missing() -> TestResult {
        let mut reads = stub();
        // A third finding of checkout's: past the two a service keeps.
        reads.patterns.push(MetricNamePatternReading {
            service_id: CHECKOUT.to_string(),
            name_pattern: "cart.{id}.size".to_string(),
            name_count: 80.0,
            data_point_count: 800.0,
        });
        reads.broken_catalog.insert(EDGE.to_string());
        let found = look_at_metrics(&reads, Uuid::nil(), now()).await?;
        let checkout = found
            .iter()
            .filter(|candidate| candidate.fingerprint.contains(CHECKOUT))
            .count();
        assert_eq!(checkout, 2);
        // A catalog that could not answer files no missing metrics.
        assert!(found
            .iter()
            .all(|candidate| candidate.insight_type != "MetricMissingMetrics"));
        Ok(())
    }

    #[tokio::test]
    async fn without_the_hour_s_metrics_no_service_seems_to_send_none() -> TestResult {
        let mut reads = stub();
        reads.broken_volumes = true;
        let found = look_at_metrics(&reads, Uuid::nil(), now()).await?;
        let kinds: Vec<&str> = found
            .iter()
            .map(|candidate| candidate.insight_type)
            .collect();
        // Only what the names read alone can say.
        assert_eq!(kinds, ["MetricHighCardinality"]);
        assert!(reads
            .read
            .lock()
            .iter()
            .all(|read| !read.starts_with("catalog:")));
        Ok(())
    }

    #[test]
    fn the_rows_read_back_as_the_gates_read_them() {
        let shapes = to_metric_shapes(&[json!({
            "name": "orders.placed",
            "primaryEntityId": CHECKOUT.to_uppercase(),
            "pointType": "Histogram",
            "temporality": "Delta",
            "bounds": [0, 5, 10],
            "buckets": ["1", "2", "3", "4"],
            "countSum": "10",
            "countMax": "4",
            "minValue": null,
            "maxValue": 2.5,
            "points": "4",
            "overflowPoints": "0"
        })]);
        assert_eq!(shapes[0].key, key("orders.placed", CHECKOUT));
        assert_eq!(shapes[0].reading.bucket_counts, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(shapes[0].reading.min_value, None);
        assert_eq!(shapes[0].reading.max_value, Some(2.5));
        let attributes = to_attribute_cardinality(&[
            json!({ "name": "m", "primaryEntityId": CHECKOUT, "key": "user.id", "valueCount": "1200", "sampleValues": ["1", null] }),
            json!({ "name": "m", "primaryEntityId": CHECKOUT, "key": "", "valueCount": "1200" }),
        ]);
        assert_eq!(attributes.len(), 1);
        assert_eq!(attributes[0].reading.sample_values, ["1", ""]);
        let served = to_served_span_sample(
            &json!({ "sampled": "900", "http_server": "450", "rpc_server": "-1" }),
        );
        assert_eq!(served.http_server_span_count, 450.0);
        assert_eq!(served.rpc_server_span_count, 0.0);
        assert_eq!(escape_like("http_server_"), "http\\_server\\_");
        let volumes = to_metric_volumes(&[
            json!({ "name": "a", "primaryEntityId": " ABC ", "points": "12" }),
            json!({ "name": "", "primaryEntityId": "abc", "points": "12" }),
        ]);
        assert_eq!(volumes, [volume("a", "abc", 12.0)]);
    }

    #[test]
    fn the_evidence_is_kept_as_node_keeps_it() {
        let window = metric_insight_window(now());
        let evidence = to_attribute_evidence(
            &volume("http.client.duration", CHECKOUT, 50_000.0),
            window,
            &MetricHighCardinalityReading {
                attribute: MetricAttributeEvidence {
                    key: "user.id".to_string(),
                    value_count: 1_200.0,
                },
                value_shape: MetricValueShape::Uuid,
                other_attributes: Vec::new(),
            },
            true,
            Some(""),
        );
        let json = evidence.to_json();
        assert_eq!(json["windowStartTime"], "2026-12-18T09:00:00.000Z");
        assert_eq!(json["windowEndTime"], "2026-12-18T10:00:00.000Z");
        assert_eq!(json["shape"], "Attribute");
        assert_eq!(json["hasOverflow"], true);
        assert!(json.get("unit").is_none());
        assert!(json.get("otherAttributes").is_none());
        assert_eq!(MetricInsightEvidence::from_json(&json), Some(evidence));
        let histogram = to_histogram_evidence(
            &volume("q", CHECKOUT, 2_000.0),
            window,
            &MetricShapeReading {
                min_value: Some(3.0),
                max_value: Some(1.0),
                ..MetricShapeReading::default()
            },
            &MetricHistogramBucketsReading {
                problem: MetricBucketProblem::NoBuckets,
                share: 100.0,
                value_count: 2_000.0,
                bound_count: 0,
                smallest_bound: None,
                largest_bound: None,
                has_default_bounds: false,
            },
            None,
        );
        // A range whose largest is below its smallest is not said.
        assert_eq!(histogram.min_value, None);
        assert_eq!(histogram.to_json()["boundCount"], 0);
        assert!(histogram.to_json().get("hasDefaultBounds").is_none());
    }
}
