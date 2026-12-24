//! What the ingest writes to the metric store under a RUM application, where
//! its charts, dashboards and monitors read it:
//!
//! - the points the application sends with `metric()` ([`RumMetrics::write_gauges`]);
//! - its `track()` events by `event.name`, and the sessions started and pages
//!   viewed by `device.type`, a minute at a time ([`EVENTS`], [`SESSIONS`],
//!   [`PAGE_VIEWS`]; Node's `ProductAnalyticsDerivedMetrics`);
//! - the recorded sessions that hit each of the application's own signals, by
//!   `signal.name` and `signal.id`, a minute at a time ([`SIGNAL_SESSIONS`];
//!   `SessionReplaySignalMetrics`): what its "Sessions hit <signal>" alerts
//!   read.
//!
//! Each server counts a minute in memory and writes it once it is over, a few
//! seconds later for late batches: one point per series a minute, however
//! busy the application. A point is a Delta Sum, so the points of two servers
//! add up, and one written late for a minute already written adds to it. A
//! crash loses the minute in hand; a server that stops writes everything
//! first ([`RumMetrics::run`]).

use crate::product_analytics::MetricPoint;
use crate::wire::{write_ch_rows, write_own_rows};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::IngestBuffer;
use ou_runtime::faults::caught;
use ou_telemetry::metric_catalog::MetricTypeEntry;
use ou_telemetry::otlp_http::OtlpIngestService;
use ou_telemetry::service_resolution::{resolve_telemetry_retention_days, TelemetryPillar};
use ou_telemetry::BudgetSignal;
use ou_telemetry::RUM_APPLICATION_ENTITY_TYPE;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

/// `track()` events, by `event.name` (`ProductAnalyticsDerivedMetric.Events`).
pub const EVENTS: &str = "oneuptime.rum.product.events";
/// Sessions started, by `device.type` (`ProductAnalyticsDerivedMetric.Sessions`).
pub const SESSIONS: &str = "oneuptime.rum.product.sessions";
/// Pages viewed, by `device.type`, never by path: one series a page would not
/// end (`ProductAnalyticsDerivedMetric.PageViews`).
pub const PAGE_VIEWS: &str = "oneuptime.rum.product.page.views";
/// Recorded sessions that hit a signal (`SESSION_REPLAY_SIGNAL_SESSIONS_METRIC`).
pub const SIGNAL_SESSIONS: &str = "oneuptime.rum.session.replay.signal.sessions";

/// The attribute an event is counted by (`PRODUCT_ANALYTICS_EVENT_NAME_ATTRIBUTE`).
pub const EVENT_NAME_ATTRIBUTE: &str = "event.name";
/// The attribute a session or a page is counted by
/// (`PRODUCT_ANALYTICS_DEVICE_TYPE_ATTRIBUTE`).
pub const DEVICE_TYPE_ATTRIBUTE: &str = "device.type";
/// A signal's name, as the session recorded it (`SESSION_REPLAY_SIGNAL_NAME_ATTRIBUTE`).
pub const SIGNAL_NAME_ATTRIBUTE: &str = "signal.name";
/// A signal's id, which outlives a rename; left out when it is not known
/// (`SESSION_REPLAY_SIGNAL_ID_ATTRIBUTE`).
pub const SIGNAL_ID_ATTRIBUTE: &str = "signal.id";

const MINUTE_MS: i64 = 60_000;
/// How long after its minute ends a count waits for late batches
/// (`PRODUCT_ANALYTICS_DERIVED_GRACE_MS`).
const GRACE_MS: i64 = 5_000;
/// How often the counts are looked at (`FLUSH_INTERVAL_MS`).
const FLUSH_INTERVAL: Duration = Duration::from_secs(15);
/// The counts held before they are written early, so a flood of event names
/// cannot grow the memory without bound (`PRODUCT_ANALYTICS_DERIVED_MAX_BUCKETS`).
const MAX_COUNTS: usize = 20_000;
/// The names remembered as in their project's catalog (`MAX_REMEMBERED_METRIC_NAMES`).
const MAX_REGISTERED: usize = 50_000;
/// The days a point is kept when its application says nothing.
const DEFAULT_RETENTION_DAYS: i64 = 30;

/// What a series counts, as the metric catalog shows it; a metric of the
/// application's own has none.
fn description(metric: &str) -> &'static str {
    match metric {
        EVENTS => "Events the application sent with track(), counted per minute, by event.name.",
        SESSIONS => "Sessions that started, counted per minute, by device.type.",
        PAGE_VIEWS => "Pages viewed, counted per minute, by device.type.",
        SIGNAL_SESSIONS => "Recorded sessions in which one of the application's own signals first fired, counted per minute, by signal.id and signal.name.",
        _ => "",
    }
}

/// A RUM application: its project, and its own id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Application {
    /// Its project.
    pub project_id: String,
    /// Its `RumApplication` row.
    pub id: String,
}

/// One thing to count in a series' minute.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Counted {
    application: Application,
    metric: &'static str,
    attributes: BTreeMap<&'static str, String>,
    minute_start_ms: i64,
}

impl Counted {
    /// One more of `metric` (one of the constants above) for the application,
    /// in the minute `at` falls in.
    pub fn new(
        application: &Application,
        metric: &'static str,
        attributes: impl IntoIterator<Item = (&'static str, String)>,
        at: DateTime<Utc>,
    ) -> Self {
        Self {
            application: application.clone(),
            metric,
            attributes: attributes.into_iter().collect(),
            minute_start_ms: at.timestamp_millis().div_euclid(MINUTE_MS) * MINUTE_MS,
        }
    }
}

/// A point of an application's metric: a Delta Sum of what a minute counted,
/// or a Gauge the application sent.
struct Point<'a> {
    metric: &'a str,
    is_sum: bool,
    at: DateTime<Utc>,
    attributes: BTreeMap<&'a str, &'a str>,
    value: Value,
}

impl Point<'_> {
    /// Its row of `MetricItemV3`, kept `retention_days` from when it was.
    fn row(
        &self,
        application: &Application,
        retention_days: i64,
        written_at: DateTime<Utc>,
    ) -> Value {
        let date_time = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S").to_string();
        let unix_nano = (i128::from(self.at.timestamp_millis()) * 1_000_000).to_string();
        json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": date_time(written_at),
            "projectId": application.project_id,
            "primaryEntityId": application.id,
            "primaryEntityType": RUM_APPLICATION_ENTITY_TYPE,
            "name": self.metric,
            "aggregationTemporality": self.is_sum.then_some("Delta"),
            "metricPointType": if self.is_sum { "Sum" } else { "Gauge" },
            "time": date_time(self.at),
            "startTime": self.is_sum.then(|| date_time(self.at)),
            "timeUnixNano": unix_nano,
            "startTimeUnixNano": self.is_sum.then_some(&unix_nano),
            "attributeKeys": self.attributes.keys().collect::<Vec<_>>(),
            "attributes": self.attributes,
            "isMonotonic": self.is_sum.then_some(true),
            "count": null,
            "sum": null,
            "min": null,
            "max": null,
            "bucketCounts": [],
            "explicitBounds": [],
            "value": self.value,
            "retentionDate": date_time(self.at + ChronoDuration::days(retention_days)),
        })
    }
}

/// Where the metrics are written, and what is known of their applications.
#[async_trait]
pub trait RumMetricStore: Send + Sync {
    /// Writes the rows of points an application sent.
    async fn write(&self, rows: &[Value]) -> Result<(), String>;
    /// Writes the rows of what OneUptime counted itself.
    async fn write_counts(&self, rows: &[Value]) -> Result<(), String>;
    /// The days the application's metrics are kept, unless that cannot be read now.
    async fn retention_days(&self, application: &Application) -> Result<i64, String>;
    /// Puts metrics in the project's catalog, where charts and monitors pick
    /// them. A miss only delays that: the points are written.
    async fn register(&self, project_id: &str, entries: &[MetricTypeEntry]);
}

/// The ingest's own store: ClickHouse, with the retention and the catalog
/// the OTLP ingest goes by.
pub struct IngestRumMetricStore {
    buffer: Arc<dyn IngestBuffer>,
    otlp: Option<Arc<OtlpIngestService>>,
}

impl IngestRumMetricStore {
    /// The store writing through `buffer`, and reading through `otlp`.
    pub fn new(buffer: Arc<dyn IngestBuffer>, otlp: Option<Arc<OtlpIngestService>>) -> Self {
        Self { buffer, otlp }
    }
}

impl fmt::Debug for IngestRumMetricStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IngestRumMetricStore")
            .field("has_otlp", &self.otlp.is_some())
            .finish_non_exhaustive()
    }
}

/// What an application's row says of how long its telemetry is kept.
const APPLICATION_RETENTION_SQL: &str = r#"SELECT "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "RumApplication" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#;

#[async_trait]
impl RumMetricStore for IngestRumMetricStore {
    async fn write(&self, rows: &[Value]) -> Result<(), String> {
        write_ch_rows(self.buffer.as_ref(), "MetricItemV3", rows)
            .await
            .map_err(|error| error.to_string())
    }

    async fn write_counts(&self, rows: &[Value]) -> Result<(), String> {
        write_own_rows(self.buffer.as_ref(), "MetricItemV3", rows)
            .await
            .map_err(|error| error.to_string())
    }

    async fn retention_days(&self, application: &Application) -> Result<i64, String> {
        let Some(otlp) = &self.otlp else {
            return Ok(DEFAULT_RETENTION_DAYS);
        };
        let project = otlp
            .pipeline_config
            .get_project_config(&application.project_id, BudgetSignal::Metrics)
            .await
            .map_err(|error| error.to_string())?;
        let mut own: (Option<i32>, Option<Value>) = (None, None);
        if let (Some(pool), Ok(id), Ok(project_id)) = (
            otlp.service_resolver.pg_pool(),
            Uuid::parse_str(&application.id),
            Uuid::parse_str(&application.project_id),
        ) {
            own = sqlx::query_as(APPLICATION_RETENTION_SQL)
                .bind(id)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .map_err(|error| format!("RUM application {id} could not be read: {error}"))?
                .unwrap_or_default();
        }
        Ok(resolve_telemetry_retention_days(
            TelemetryPillar::Metrics,
            None,
            own.1.as_ref(),
            own.0.map(i64::from),
            project.project_retention_config.as_ref(),
            (project.retention_days > 0).then_some(project.retention_days),
            project.max_retention_days,
        ))
    }

    async fn register(&self, project_id: &str, entries: &[MetricTypeEntry]) {
        if let Some(otlp) = &self.otlp {
            otlp.service_resolver
                .index_metrics(project_id, entries)
                .await;
        }
    }
}

/// The RUM applications' metrics, and the minutes being counted.
pub struct RumMetrics {
    store: Arc<dyn RumMetricStore>,
    counts: Mutex<HashMap<Counted, u64>>,
    // The metrics this server has put in a project's catalog.
    registered: Mutex<HashSet<(String, String)>>,
}

impl fmt::Debug for RumMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RumMetrics")
            .field("counts", &self.counts.lock().len())
            .finish_non_exhaustive()
    }
}

impl RumMetrics {
    /// Metrics written to `store`.
    pub fn new(store: Arc<dyn RumMetricStore>) -> Self {
        Self {
            store,
            counts: Mutex::new(HashMap::new()),
            registered: Mutex::new(HashSet::new()),
        }
    }

    /// Writes the points the application sent with `metric()`
    /// (`buildMetricRows`), received at `received_at`.
    pub async fn write_gauges(
        &self,
        application: &Application,
        points: &[MetricPoint],
        received_at: DateTime<Utc>,
    ) -> Result<(), String> {
        if points.is_empty() {
            return Ok(());
        }
        let retention_days = self.store.retention_days(application).await?;
        let rows: Vec<Value> = points
            .iter()
            .map(|sent| {
                let point = Point {
                    metric: &sent.name,
                    is_sum: false,
                    at: sent.time,
                    attributes: sent
                        .attributes
                        .iter()
                        .map(|(key, value)| (key.as_str(), value.as_str()))
                        .collect(),
                    value: json!(sent.value),
                };
                point.row(application, retention_days, received_at)
            })
            .collect();
        self.store.write(&rows).await?;
        let names = points.iter().map(|point| point.name.as_str());
        self.register(&application.project_id, names).await;
        Ok(())
    }

    /// Counts each once.
    pub async fn count(&self, counted: impl IntoIterator<Item = Counted>) {
        let is_full = {
            let mut counts = self.counts.lock();
            for one in counted {
                *counts.entry(one).or_default() += 1;
            }
            counts.len() >= MAX_COUNTS
        };
        if is_full {
            self.write_all().await;
        }
    }

    /// Writes every minute that is over at `now`, its grace too.
    pub async fn write_finished(&self, now: DateTime<Utc>) {
        self.write_minutes(Some(now.timestamp_millis() - MINUTE_MS - GRACE_MS))
            .await;
    }

    /// Writes every minute, finished or not: the server is stopping.
    pub async fn write_all(&self) {
        self.write_minutes(None).await;
    }

    /// Writes the minutes that began at `last_start_ms` or before, or all. While it cannot be read
    /// for how long an application's metrics are kept, its minutes wait for the next time, unless
    /// there is none.
    async fn write_minutes(&self, last_start_ms: Option<i64>) {
        let mut due: Vec<(Counted, u64)> = Vec::new();
        self.counts.lock().retain(|counted, count| {
            let is_due = last_start_ms.is_none_or(|last| counted.minute_start_ms <= last);
            if is_due {
                due.push((counted.clone(), *count));
            }
            !is_due
        });
        if due.is_empty() {
            return;
        }
        due.sort();
        let written_at = Utc::now();
        let applications: BTreeSet<Application> = due
            .iter()
            .map(|(counted, _)| counted.application.clone())
            .collect();
        let mut kept_for: BTreeMap<Application, i64> = BTreeMap::new();
        for application in applications {
            match self.store.retention_days(&application).await {
                Ok(days) => {
                    kept_for.insert(application, days);
                }
                Err(error) => tracing::warn!(
                    %error,
                    "could not read how long RUM application {} keeps its metrics",
                    application.id
                ),
            }
        }
        if last_start_ms.is_some() {
            let mut counts = self.counts.lock();
            due.retain(|(counted, count)| {
                let is_known = kept_for.contains_key(&counted.application);
                if !is_known {
                    *counts.entry(counted.clone()).or_default() += count;
                }
                is_known
            });
        }
        if due.is_empty() {
            return;
        }
        let mut names: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
        for (counted, _) in &due {
            let application = &counted.application;
            names
                .entry(&application.project_id)
                .or_default()
                .insert(counted.metric);
        }
        let rows: Vec<Value> = due
            .iter()
            .map(|(counted, count)| {
                let point = Point {
                    metric: counted.metric,
                    is_sum: true,
                    at: DateTime::from_timestamp_millis(counted.minute_start_ms)
                        .unwrap_or_default(),
                    attributes: counted
                        .attributes
                        .iter()
                        .map(|(key, value)| (*key, value.as_str()))
                        .collect(),
                    value: json!(count),
                };
                let kept = kept_for.get(&counted.application).copied();
                point.row(
                    &counted.application,
                    kept.unwrap_or(DEFAULT_RETENTION_DAYS),
                    written_at,
                )
            })
            .collect();
        if let Err(error) = self.store.write_counts(&rows).await {
            tracing::error!(
                %error,
                "could not write {} per-minute counts of RUM applications; their charts and alerts miss them",
                due.len()
            );
            return;
        }
        for (project_id, names) in names {
            self.register(project_id, names).await;
        }
    }

    /// Puts the metrics in the project's catalog, each once a server.
    async fn register<'a>(&self, project_id: &str, names: impl IntoIterator<Item = &'a str>) {
        let entries: Vec<MetricTypeEntry> = {
            let mut registered = self.registered.lock();
            if registered.len() >= MAX_REGISTERED {
                registered.clear();
            }
            names
                .into_iter()
                .filter(|name| registered.insert((project_id.to_string(), (*name).to_string())))
                .map(|name| MetricTypeEntry {
                    name: name.to_string(),
                    description: Some(description(name).to_string()),
                    unit: Some(String::new()),
                    ..MetricTypeEntry::default()
                })
                .collect()
        };
        if !entries.is_empty() {
            self.store.register(project_id, &entries).await;
        }
    }

    /// Writes each minute as it ends, until `shutdown` says the server is
    /// stopping; then everything.
    pub async fn run(self: Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        let mut interval = tokio::time::interval(FLUSH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let stop = async move {
            let _ = shutdown.wait_for(|stop| *stop).await;
        };
        tokio::pin!(stop);
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    let _ = caught(self.write_finished(Utc::now())).await;
                }
                () = &mut stop => break,
            }
        }
        self.write_all().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::MemoryIngestBuffer;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn rum_metrics_store_and_shutdown_loop_cover_all_paths() {
        let buf = Arc::new(MemoryIngestBuffer::default());
        let store = Arc::new(IngestRumMetricStore::new(buf.clone(), None));
        assert!(format!("{store:?}").contains("IngestRumMetricStore"));

        let app = Application {
            project_id: "00000000-0000-0000-0000-000000000001".to_string(),
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
        };
        assert_eq!(store.retention_days(&app).await, Ok(DEFAULT_RETENTION_DAYS));
        store.register(&app.project_id, &[]).await;

        assert!(!description(EVENTS).is_empty());
        assert!(!description(SESSIONS).is_empty());
        assert!(!description(PAGE_VIEWS).is_empty());
        assert!(!description(SIGNAL_SESSIONS).is_empty());
        assert_eq!(description("custom.metric"), "");

        let metrics = Arc::new(RumMetrics::new(store));
        assert!(format!("{metrics:?}").contains("RumMetrics"));

        let now = Utc::now();
        metrics
            .count([
                Counted::new(
                    &app,
                    EVENTS,
                    [(EVENT_NAME_ATTRIBUTE, "purchase".to_string())],
                    now - ChronoDuration::minutes(2),
                ),
                Counted::new(
                    &app,
                    SESSIONS,
                    [(DEVICE_TYPE_ATTRIBUTE, "desktop".to_string())],
                    now,
                ),
            ])
            .await;
        let (tx, rx) = watch::channel(false);
        let runner = tokio::spawn(Arc::clone(&metrics).run(rx));
        let _ = tx.send(true);
        let _ = runner.await;
        assert!(buf.rows_for_table("MetricItemV3").len() >= 2);
    }

    /// Says for how long metrics are kept only once that can be read.
    #[derive(Default)]
    struct ReadLater {
        can_be_read: AtomicBool,
        written: Mutex<Vec<Value>>,
    }

    #[async_trait]
    impl RumMetricStore for ReadLater {
        async fn write(&self, rows: &[Value]) -> Result<(), String> {
            self.written.lock().extend_from_slice(rows);
            Ok(())
        }

        async fn write_counts(&self, rows: &[Value]) -> Result<(), String> {
            self.write(rows).await
        }

        async fn retention_days(&self, _: &Application) -> Result<i64, String> {
            if self.can_be_read.load(Ordering::Relaxed) {
                Ok(7)
            } else {
                Err("PostgreSQL is away".to_string())
            }
        }

        async fn register(&self, _: &str, _: &[MetricTypeEntry]) {}
    }

    /// Nothing is written while nobody can say for how long it is kept (#18869), but for what a
    /// server counted that stops.
    #[tokio::test]
    async fn metrics_wait_until_it_can_be_read_for_how_long_they_are_kept() -> Result<(), String> {
        let store = Arc::new(ReadLater::default());
        let metrics = RumMetrics::new(store.clone());
        let app = Application {
            project_id: "00000000-0000-0000-0000-000000000001".to_string(),
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
        };
        let now = Utc::now();
        let begun = now - ChronoDuration::minutes(2);
        let viewed = || {
            let device = (DEVICE_TYPE_ATTRIBUTE, "desktop".to_string());
            Counted::new(&app, PAGE_VIEWS, [device], begun)
        };
        let point = MetricPoint {
            name: "cart.size".to_string(),
            value: 3.0,
            time: now,
            attributes: BTreeMap::new(),
        };
        let points = std::slice::from_ref(&point);

        metrics.count([viewed()]).await;
        metrics.write_finished(now).await;
        assert!(metrics.write_gauges(&app, points, now).await.is_err());
        assert!(store.written.lock().is_empty());

        store.can_be_read.store(true, Ordering::Relaxed);
        metrics.count([viewed()]).await;
        metrics.write_finished(now).await;
        metrics.write_gauges(&app, points, now).await?;
        let values = |store: &ReadLater| -> Vec<Value> {
            let mut rows = store.written.lock();
            rows.drain(..).map(|row| row["value"].clone()).collect()
        };
        assert_eq!(values(&store), [json!(2), json!(3.0)]);

        store.can_be_read.store(false, Ordering::Relaxed);
        metrics.count([viewed()]).await;
        metrics.write_all().await;
        assert_eq!(values(&store), [json!(1)]);
        Ok(())
    }
}
