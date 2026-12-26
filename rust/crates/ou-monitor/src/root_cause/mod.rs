//! What the reason of an incident or alert says of the metrics it is about, besides the conditions
//! that were met (`MonitorCriteriaEvaluator.buildRootCauseContext`): what the monitor watches, the
//! resources the criteria is met by, the worst first, what probably went wrong, and where the
//! Dashboard shows more.
//!
//! It is written when a record opens or the status of the monitor changes. A check that changes
//! nothing reads nothing for it.

mod affected;
mod entry;
mod identity;
mod kubernetes;
mod links;
mod list;
mod metric;
mod names;
mod platform;
mod read;

#[cfg(test)]
mod tests;

use self::affected::{Affected, Breach, Measured, MetSeries};
use self::entry::Listing;
use self::identity::Identity;
use self::kubernetes::LogLine;
use self::links::Links;
use self::platform::Watched;
use crate::criteria::{NotJudged, PerSeriesMatch};
use crate::criteria_types::compared::{conditions_on_metrics, ComparedMetric, ReadMetrics};
use crate::criteria_types::monitor_type;
use crate::infra_scoping::{metric_config_for_step, resolve_infra_scope, ResolvedInfraScope};
use crate::json::items;
use crate::telemetry_monitor::{rows_of_check, RowsOfCheck};
use chrono::{DateTime, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// The platforms whose resources a reason names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Kubernetes,
    Proxmox,
    OpenStack,
    VMware,
    DockerSwarm,
    Ceph,
    StorageArray,
    XcpNg,
}

impl Platform {
    const ALL: [Self; 8] = [
        Self::Kubernetes,
        Self::Proxmox,
        Self::OpenStack,
        Self::VMware,
        Self::DockerSwarm,
        Self::Ceph,
        Self::StorageArray,
        Self::XcpNg,
    ];

    const fn monitor_type(self) -> &'static str {
        match self {
            Self::Kubernetes => monitor_type::KUBERNETES,
            Self::Proxmox => monitor_type::PROXMOX,
            Self::OpenStack => monitor_type::OPENSTACK,
            Self::VMware => monitor_type::VMWARE,
            Self::DockerSwarm => monitor_type::DOCKER_SWARM,
            Self::Ceph => monitor_type::CEPH,
            Self::StorageArray => monitor_type::STORAGE_ARRAY,
            Self::XcpNg => monitor_type::XCP_NG,
        }
    }

    fn of(monitor_type: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|platform| platform.monitor_type() == monitor_type)
    }
}

/// A criteria that was met, and by what.
#[derive(Clone, Copy)]
pub(crate) struct Met<'a> {
    pub(crate) criteria: &'a Map<String, Value>,
    /// Which of its conditions were met, in their order, by a check that was judged as a whole.
    pub(crate) conditions: &'a [bool],
    /// The series that met it, of one that was judged series by series.
    pub(crate) series: &'a [&'a PerSeriesMatch],
}

impl Met<'_> {
    fn has_met(&self, condition: usize) -> bool {
        let is_met = |met: &[bool]| met.get(condition) == Some(&true);
        is_met(self.conditions) || self.series.iter().any(|one| is_met(&one.conditions_met))
    }
}

/// The monitor a check was judged for.
#[derive(Clone, Copy)]
pub(crate) struct MonitorOfCheck<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) monitor_type: &'a str,
    pub(crate) step: &'a Map<String, Value>,
}

/// Writes what the reasons of a check say of its metrics.
pub(crate) struct Reasons<'a> {
    pool: &'a PgPool,
    clickhouse: Option<&'a ClickHouseClient>,
    monitor: MonitorOfCheck<'a>,
    /// The Dashboard of its project: `https://oneuptime.example.com/dashboard/<project>`.
    dashboard: String,
    check: &'a Value,
    /// The series of the check by their fingerprints.
    series: HashMap<&'a str, &'a Value>,
    now: DateTime<Utc>,
}

/// What was read for a reason.
#[derive(Default)]
struct Found {
    /// What the monitor watches.
    scope: ResolvedInfraScope,
    /// The resources behind a check that was judged as a whole.
    resources: Vec<Measured>,
    /// The resource each series is of, by its fingerprint.
    of_series: HashMap<String, Identity>,
}

/// Puts what a reason says of its metrics into its text. A Metrics monitor says what the metric is
/// before what was found of it. The window that was judged is said last.
fn placed(monitor_type: &str, root_cause: &str, context: &MarkdownText) -> String {
    const FOUND: &str = "\n**Filter Conditions Met**: ";
    const WINDOW: &str = "\n**Window Judged**: ";
    let said_after: &[&str] = match monitor_type {
        monitor_type::METRICS => &[FOUND, WINDOW],
        _ => &[WINDOW],
    };
    let place = said_after.iter().find_map(|next| root_cause.find(next));
    let (before, after) = root_cause.split_at(place.unwrap_or(root_cause.len()));
    format!("{before}\n{context}\n{after}")
}

/// The query whose rows name the resources. The series of a formula are named by the rows of its
/// first metric. Without series, no rows have the values of a formula.
fn query_behind(compared: &ComparedMetric, met: Met<'_>) -> Option<usize> {
    let mut metrics = compared.parts.iter().filter(|part| !part.is_formula);
    if !compared.is_formula {
        return Some(compared.slot);
    }
    let first = metrics.next().map(|part| part.slot);
    first.filter(|_| !met.series.is_empty())
}

impl<'a> Reasons<'a> {
    pub(crate) fn new(
        (pool, clickhouse): (&'a PgPool, Option<&'a ClickHouseClient>),
        monitor: MonitorOfCheck<'a>,
        dashboard: String,
        check: &'a Value,
        now: DateTime<Utc>,
    ) -> Self {
        let series = items(check.get("seriesBreakdown")).iter();
        let series = series.filter_map(|one| Some((one.get("fingerprint")?.as_str()?, one)));
        Self {
            pool,
            clickhouse,
            monitor,
            dashboard,
            check,
            series: series.collect(),
            now,
        }
    }

    /// The reason of a criteria with what is known of all it was met by.
    pub(crate) async fn of_criteria(&self, met: Met<'_>, root_cause: &str) -> String {
        let compared = self.described(met);
        let found = self.find(met, compared.as_ref()).await;
        let affected = self.affected(met, compared.as_ref(), &found);
        let mut sections = self.sections(met, compared.as_ref(), &affected, &found);
        let restarts = compared.as_ref().is_some_and(kubernetes::counts_restarts);
        let is_kubernetes = self.monitor.monitor_type == monitor_type::KUBERNETES;
        if let Some(worst) = affected.first().filter(|_| is_kubernetes && restarts) {
            let lines = self.container_logs(worst, met, &found).await;
            sections.extend(kubernetes::logs_of(worst, &lines));
        }
        self.reason(root_cause, &sections)
    }

    /// The reason of each series with what is known of it alone, in their order.
    pub(crate) async fn of_each_series(&self, met: Met<'_>) -> Vec<String> {
        let found = self.find(met, self.described(met).as_ref()).await;
        let reason_of = |one: &&PerSeriesMatch| {
            let alone = Met {
                series: &[*one],
                ..met
            };
            let compared = self.described(alone);
            let affected = self.affected(alone, compared.as_ref(), &found);
            let sections = self.sections(alone, compared.as_ref(), &affected, &found);
            self.reason(&one.root_cause, &sections)
        };
        met.series.iter().map(reason_of).collect()
    }

    fn reason(&self, root_cause: &str, sections: &[MarkdownText]) -> String {
        if sections.is_empty() {
            return root_cause.to_string();
        }
        let context = list::joined(sections, "\n");
        placed(self.monitor.monitor_type, root_cause, &context)
    }

    fn settings(&self) -> Option<&'a Map<String, Value>> {
        metric_config_for_step(self.monitor.step, self.monitor.monitor_type)
    }

    /// The queries and the formulas of the check.
    fn queries(&self) -> [&'a [Value]; 2] {
        let check = self.check;
        ["queryConfigs", "formulaConfigs"].map(|kind| {
            let view = check.get("metricViewConfig");
            items(view.and_then(|view| view.get(kind)))
        })
    }

    fn entry_of(&self, series: &PerSeriesMatch) -> Option<&'a Value> {
        self.series.get(series.fingerprint.as_str()).copied()
    }

    fn compared(
        &self,
        condition: &Map<String, Value>,
        series: Option<&PerSeriesMatch>,
    ) -> Option<ComparedMetric> {
        let read = ReadMetrics {
            monitor_type: self.monitor.monitor_type,
            check: self.check,
            series: series.and_then(|series| self.entry_of(series)),
        };
        ComparedMetric::of(&read, condition)
    }

    /// The condition that the reason describes: one that was met by values past its threshold,
    /// else the first that was met at all, else the first that names a metric.
    fn described(&self, met: Met<'_>) -> Option<ComparedMetric> {
        let compared = |(place, condition): (usize, &Map<String, Value>)| {
            let mut series = met.series.iter();
            let first = series.find(|one| one.conditions_met.get(place) == Some(&true));
            self.compared(condition, first.or(met.series.first()).copied())
        };
        let mut of_met = conditions_on_metrics(met.criteria)
            .filter(|(place, _)| met.has_met(*place))
            .filter_map(compared);
        let first = of_met.next();
        if first
            .as_ref()
            .is_some_and(|first| !first.breaching.is_empty())
        {
            return first;
        }
        let past = of_met.find(|one| !one.breaching.is_empty());
        past.or(first).or_else(|| {
            let mut all: Vec<ComparedMetric> = conditions_on_metrics(met.criteria)
                .filter_map(compared)
                .collect();
            let named = all.iter().position(|one| !one.alias.is_empty());
            (!all.is_empty()).then(|| all.swap_remove(named.unwrap_or(0)))
        })
    }

    /// Reads what the reason names. It is written without what cannot be read.
    async fn find(&self, met: Met<'_>, compared: Option<&ComparedMetric>) -> Found {
        let MonitorOfCheck {
            project_id,
            monitor_type,
            ..
        } = self.monitor;
        let query = compared.and_then(|compared| query_behind(compared, met));
        let platform = Platform::of(monitor_type);
        if let (Some(platform), Some(compared), Some(query)) = (platform, compared, query) {
            match self.read(platform, met, compared, query).await {
                Ok(Some(found)) => return found,
                Ok(None) => {}
                Err(error) => tracing::warn!(
                    %error,
                    %project_id,
                    "The resources a monitor's reason is about could not be read: it names none."
                ),
            }
        }
        let metric = compared.and_then(ComparedMetric::metric);
        let settings = self.settings();
        let scope = resolve_infra_scope(self.pool, project_id, monitor_type, settings, metric);
        Found {
            scope: scope.await,
            ..Found::default()
        }
    }

    async fn read(
        &self,
        platform: Platform,
        met: Met<'_>,
        compared: &ComparedMetric,
        query: usize,
    ) -> Result<Option<Found>, ReadError> {
        let Some((clickhouse, window)) = self.clickhouse.zip(self.window()) else {
            return Ok(None);
        };
        let MonitorOfCheck {
            project_id,
            monitor_type,
            step,
        } = self.monitor;
        let of = (project_id, monitor_type);
        let rows = rows_of_check(self.pool, of, step, query, window).await?;
        let Some(rows) = rows else {
            return Ok(None);
        };
        let mut found = Found::default();
        if met.series.is_empty() {
            let breach = Breach::of(platform, met.criteria);
            let resources = read::resources(clickhouse, platform, &rows, compared, &breach);
            found.resources = resources.await?;
        } else {
            found.of_series = read::of_series(clickhouse, platform, &rows, met.series).await?;
        }
        let RowsOfCheck { scope, .. } = rows;
        Ok(Some(Found { scope, ..found }))
    }

    /// The window the check read.
    fn window(&self) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        let window = self.check.get("startAndEndDate")?;
        let end = |name: &str| {
            let time = window.get(name)?.as_str()?;
            Some(DateTime::parse_from_rfc3339(time).ok()?.with_timezone(&Utc))
        };
        Some((end("startValue")?, end("endValue")?))
    }

    fn affected(
        &self,
        met: Met<'_>,
        compared: Option<&ComparedMetric>,
        found: &Found,
    ) -> Vec<Affected> {
        let Some((platform, compared)) = Platform::of(self.monitor.monitor_type).zip(compared)
        else {
            return Vec::new();
        };
        let breach = Breach::of(platform, met.criteria);
        if met.series.is_empty() {
            return affected::of_rows(compared, &breach, &found.resources);
        }
        let series: Vec<MetSeries<'_>> = met
            .series
            .iter()
            .map(|one| {
                let of_it = conditions_on_metrics(met.criteria)
                    .filter(|(place, _)| one.conditions_met.get(*place) == Some(&true));
                MetSeries {
                    labels: one.identity(),
                    compared: of_it
                        .filter_map(|(_, condition)| self.compared(condition, Some(*one)))
                        .collect(),
                    of_a_row: found.of_series.get(&one.fingerprint),
                }
            })
            .collect();
        affected::of_series(platform, compared, &breach, &series)
    }

    fn watched<'b>(&'b self, met: Met<'b>, found: &'b Found) -> Watched<'b> {
        let [queries, _] = self.queries();
        let first = queries.first();
        let first = first.and_then(|query| query.pointer("/metricQueryData/filterData/metricName"));
        Watched {
            monitor_type: self.monitor.monitor_type,
            settings: self.settings(),
            scope: &found.scope,
            labels: met.series.first().map(|one| one.identity()),
            first_metric: first
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty()),
        }
    }

    /// The parts of what is said, in their order.
    fn sections(
        &self,
        met: Met<'_>,
        compared: Option<&ComparedMetric>,
        affected: &[Affected],
        found: &Found,
    ) -> Vec<MarkdownText> {
        let watched = self.watched(met, found);
        let mut sections: Vec<MarkdownText> = watched.details(compared).into_iter().collect();
        let Some(platform) = Platform::of(self.monitor.monitor_type) else {
            let of_metric = compared.map(|compared| self.of_metric(met, compared, found));
            let is_first = sections.is_empty();
            sections.extend(of_metric.map(|text| {
                if is_first {
                    text
                } else {
                    FeedMarkdown::template(&["\n\n", ""], &[MarkdownArg::Markdown(&text)])
                }
            }));
            return sections;
        };
        let name = watched.name();
        let listing = Listing {
            platform,
            scope: &name,
            metric: compared.map_or("", |compared| &compared.name),
        };
        let is_kubernetes = platform == Platform::Kubernetes;
        match affected::list(&listing, affected) {
            Some(list) => sections.push(list),
            None if is_kubernetes => {}
            None => sections.extend(affected::summary(self.check)),
        }
        let worst = compared.zip(affected.first()).filter(|_| is_kubernetes);
        sections.extend(worst.and_then(|(compared, worst)| kubernetes::analysis(compared, worst)));
        sections
    }

    /// The metric itself: what it is, its values past the threshold and the pages that show it.
    fn of_metric(&self, met: Met<'_>, compared: &ComparedMetric, found: &Found) -> MarkdownText {
        let [queries, formulas] = self.queries();
        let links = Links {
            dashboard: &self.dashboard,
            monitor_type: self.monitor.monitor_type,
            settings: self.settings(),
            queries,
            formulas,
            scope: &found.scope,
            series: met.series.first().and_then(|one| self.entry_of(one)),
            now: self.now,
        };
        let mut sections = metric::sections_of(compared);
        sections.extend(links.sections_of(compared));
        list::joined(&sections, "\n")
    }

    /// The last lines of the container that restarts the most.
    async fn container_logs(&self, worst: &Affected, met: Met<'_>, found: &Found) -> Vec<LogLine> {
        let Some(clickhouse) = self.clickhouse else {
            return Vec::new();
        };
        let cluster = self.watched(met, found).known_name();
        let project_id = self.monitor.project_id;
        let of = (cluster.as_deref(), &worst.resource);
        let lines = read::container_logs(clickhouse, project_id, of, self.now).await;
        lines.unwrap_or_else(|error| {
            tracing::warn!(
                %error,
                %project_id,
                "The logs of a container that restarts could not be read: its incident has none."
            );
            Vec::new()
        })
    }
}

/// Why the resources of a reason could not be read.
#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    ClickHouse(#[from] ClickHouseError),
    /// A filter of its query cannot be read.
    #[error(transparent)]
    Query(#[from] NotJudged),
}
