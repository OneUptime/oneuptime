//! A Power BI dataset whose refresh failed, until a later one completes
//! (Node's `Types/DataObservability/DataBiRefreshAlert`), as the BI tool
//! keeps it (`DataBiConnection.failedRefreshes`) and as the five-minute check
//! reads it.
//!
//! A failed refresh is a state, not an event: the dataset goes on showing the
//! data of its last completed refresh until a later one completes. So it
//! writes 1 while it fails, 0 for the hour after a later refresh completed,
//! and nothing after that.

use crate::data_observability::js::{clamp_utf16, date_parse, js_trim};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// The days a dashboard's views are counted over (`DATA_DASHBOARD_USAGE_WINDOW_DAYS`).
pub const DATA_DASHBOARD_USAGE_WINDOW_DAYS: i64 = 28;

/// The days a dataset's refreshes are counted over (`DATA_DASHBOARD_REFRESH_WINDOW_DAYS`).
pub const DATA_DASHBOARD_REFRESH_WINDOW_DAYS: i64 = 7;

/// The people listed as who views a dashboard most (`MAX_DATA_DASHBOARD_TOP_VIEWERS`).
pub const MAX_DATA_DASHBOARD_TOP_VIEWERS: usize = 10;

/// The latest refreshes kept with a dashboard (`MAX_DATA_DASHBOARD_REFRESHES`).
pub const MAX_DATA_DASHBOARD_REFRESHES: usize = 10;

/// How long a dataset that recovered goes on writing 0
/// (`DATA_BI_REFRESH_RECOVERY_WINDOW_IN_MS`): an hour.
pub const DATA_BI_REFRESH_RECOVERY_WINDOW_IN_MS: i64 = 60 * 60 * 1000;

/// The most datasets kept on one BI tool (`MAX_DATA_BI_FAILED_REFRESHES`).
pub const MAX_DATA_BI_FAILED_REFRESHES: usize = 2_000;

/// The longest text kept (`MAX_TEXT_LENGTH`), in UTF-16 units.
const MAX_TEXT_LENGTH: usize = 500;

/// The longest dataset id kept (`MAX_ID_LENGTH`), in UTF-16 units.
const MAX_ID_LENGTH: usize = 100;

/// How a refresh went (`DataBiRefreshStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataBiRefreshStatus {
    /// It completed.
    Completed,
    /// It failed.
    Failed,
    /// It was cancelled.
    Cancelled,
    /// It was turned off before it ran.
    Disabled,
    /// It is still running.
    InProgress,
    /// Power BI did not say.
    Unknown,
}

impl DataBiRefreshStatus {
    /// Node's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Disabled => "Disabled",
            Self::InProgress => "In Progress",
            Self::Unknown => "Unknown",
        }
    }

    /// The status `value` names exactly, if it names one (`readDataBiRefreshStatus`).
    pub fn read(value: Option<&Value>) -> Option<Self> {
        match value?.as_str()? {
            "Completed" => Some(Self::Completed),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            "Disabled" => Some(Self::Disabled),
            "In Progress" => Some(Self::InProgress),
            "Unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    /// A refresh that ended without completing (`isDataBiRefreshFailure`).
    pub fn is_failure(self) -> bool {
        matches!(self, Self::Failed | Self::Cancelled)
    }

    /// A refresh that ended one way or the other: completed, failed or cancelled
    /// (`isDataBiRefreshFinished`).
    pub fn is_finished(self) -> bool {
        self == Self::Completed || self.is_failure()
    }
}

/// Who views a dashboard most (`DataDashboardViewer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDashboardViewer {
    /// As the tool names them: an email address, mostly.
    pub viewer: String,
    /// Views in the last 28 days.
    pub views: u64,
    /// When they last opened it (ISO).
    pub last_viewed_at: String,
}

/// Who views a dashboard most, kept with it (`DataDashboardUsageSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataDashboardUsageSummary {
    /// When the views counted start, while that is well inside the 28 days.
    pub since: Option<String>,
    /// Top viewers in the last 28 days.
    pub top_viewers: Vec<DataDashboardViewer>,
}

impl DataDashboardUsageSummary {
    /// As `DataDashboard.usageSummary` keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "since": self.since,
            "topViewers": self.top_viewers.iter().map(|v| json!({
                "viewer": v.viewer,
                "views": v.views,
                "lastViewedAt": v.last_viewed_at,
            })).collect::<Vec<_>>(),
        })
    }
}

/// One refresh of a dataset (`DataDashboardRefresh`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDashboardRefresh {
    /// How it went.
    pub status: DataBiRefreshStatus,
    /// When it started (ISO).
    pub started_at: Option<String>,
    /// When it ended (ISO).
    pub ended_at: Option<String>,
    /// How it was started, as the tool says: Scheduled, OnDemand, ViaApi...
    pub refresh_type: Option<String>,
    /// Its error, for a failed or cancelled refresh.
    pub error: Option<String>,
}

impl DataDashboardRefresh {
    /// As JSON keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "status": self.status.as_str(),
            "startedAt": self.started_at,
            "endedAt": self.ended_at,
            "type": self.refresh_type,
            "error": self.error,
        })
    }
}

/// The refreshes of the data a dashboard charts (`DataDashboardRefreshHistory`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDashboardRefreshHistory {
    /// The refresh the dashboard's data is as fresh as.
    pub last: Option<DataDashboardRefresh>,
    /// Refreshes in the last seven days.
    pub refresh_count: Option<u64>,
    /// Failures in the last seven days.
    pub failure_count: Option<u64>,
    /// The latest refreshes, newest first.
    pub refreshes: Vec<DataDashboardRefresh>,
}

impl DataDashboardRefreshHistory {
    /// As `DataDashboard.refreshHistory` keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "last": self.last.as_ref().map(DataDashboardRefresh::to_json),
            "refreshCount": self.refresh_count,
            "failureCount": self.failure_count,
            "refreshes": self.refreshes.iter().map(DataDashboardRefresh::to_json).collect::<Vec<_>>(),
        })
    }
}

/// The time a refresh is known by (`getDataDashboardRefreshTime`): when it ended, or when it
/// started while it runs.
pub fn get_data_dashboard_refresh_time(refresh: Option<&DataDashboardRefresh>) -> Option<&str> {
    let refresh = refresh?;
    refresh
        .ended_at
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| refresh.started_at.as_deref().filter(|s| !s.is_empty()))
}

/// What one read says of a dataset behind the tool's dashboards (`DataBiDatasetRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataBiDatasetRead {
    /// Its id, in lower case.
    pub dataset_id: String,
    /// Its name.
    pub name: String,
    /// Its workspace's name.
    pub workspace: Option<String>,
    /// Its refreshes: `None` when not read, `Some(None)` when it has none, `Some(Some(h))` when read.
    pub refresh: Option<Option<DataDashboardRefreshHistory>>,
}

/// A dataset whose refresh failed, kept on its BI tool (`DataBiFailedRefresh`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataBiFailedRefresh {
    /// Its id, in lower case.
    pub dataset_id: String,
    /// Its name.
    pub dataset_name: String,
    /// Its workspace's name.
    pub workspace: Option<String>,
    /// How its latest finished refresh went: Failed or Cancelled.
    pub status: DataBiRefreshStatus,
    /// When that refresh ended, or started.
    pub failed_at: Option<String>,
    /// Its error.
    pub error: Option<String>,
    /// When a read found a later refresh completed; none while it is failing.
    pub recovered_at: Option<String>,
}

impl DataBiFailedRefresh {
    /// As `DataBiConnection.failedRefreshes` keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "datasetId": self.dataset_id,
            "datasetName": self.dataset_name,
            "workspace": self.workspace,
            "status": self.status.as_str(),
            "failedAt": self.failed_at,
            "error": self.error,
            "recoveredAt": self.recovered_at,
        })
    }
}

/// The text of `value`, trimmed and cut to `max_length`, when it is a string
/// with something in it (`readText`).
fn read_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    let trimmed = js_trim(value?.as_str()?);
    (!trimmed.is_empty()).then(|| clamp_utf16(trimmed, max_length).into_owned())
}

/// The text of `value` when JavaScript's `Date.parse` reads a time in it (`readTime`).
fn read_time(value: Option<&Value>) -> Option<String> {
    read_text(value, MAX_TEXT_LENGTH).filter(|text| date_parse(text).is_some())
}

/// One dataset kept, when it fits (`readDataBiFailedRefreshes`' item).
fn read_failed_refresh(item: &Map<String, Value>) -> Option<DataBiFailedRefresh> {
    let dataset_id = read_text(item.get("datasetId"), MAX_ID_LENGTH)?.to_lowercase();
    let status =
        DataBiRefreshStatus::read(item.get("status")).filter(|status| status.is_failure())?;
    Some(DataBiFailedRefresh {
        dataset_name: read_text(item.get("datasetName"), MAX_TEXT_LENGTH)
            .unwrap_or_else(|| dataset_id.clone()),
        dataset_id,
        workspace: read_text(item.get("workspace"), MAX_TEXT_LENGTH),
        status,
        failed_at: read_time(item.get("failedAt")),
        error: read_text(item.get("error"), MAX_TEXT_LENGTH),
        recovered_at: read_time(item.get("recoveredAt")),
    })
}

/// The datasets kept on a BI tool, read strictly: anything that does not fit
/// is left out, and so is a dataset named twice after its first
/// (`readDataBiFailedRefreshes`).
pub fn read_data_bi_failed_refreshes(value: Option<&Value>) -> Vec<DataBiFailedRefresh> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut refreshes = Vec::new();
    for item in items {
        let Some(refresh) = item.as_object().and_then(read_failed_refresh) else {
            continue;
        };
        if seen.insert(refresh.dataset_id.clone()) {
            refreshes.push(refresh);
        }
    }
    refreshes.truncate(MAX_DATA_BI_FAILED_REFRESHES);
    refreshes
}

/// What a dataset kept writes now: 1 while it is failing, 0 for the hour
/// after it recovered, and nothing after that (`getDataBiRefreshFailedValue`).
pub fn data_bi_refresh_failed_value(
    refresh: &DataBiFailedRefresh,
    now: DateTime<Utc>,
) -> Option<f64> {
    let Some(recovered_at) = refresh.recovered_at.as_deref() else {
        return Some(1.0);
    };
    let since_recovery = now.timestamp_millis() - date_parse(recovered_at)?;
    (since_recovery < DATA_BI_REFRESH_RECOVERY_WINDOW_IN_MS).then_some(0.0)
}

fn refresh_time_ms(refresh: &DataDashboardRefresh) -> i64 {
    get_data_dashboard_refresh_time(Some(refresh))
        .and_then(date_parse)
        .unwrap_or(0)
}

/// The dataset's latest refresh that finished (`getLatestFinishedRefresh`) - the one its data is
/// as fresh as, or failed to be - or `None` when none did: one still running, or Disabled or
/// Unknown, says nothing of how the last one went.
pub fn get_latest_finished_refresh(
    history: Option<&DataDashboardRefreshHistory>,
) -> Option<DataDashboardRefresh> {
    let history = history?;
    let mut finished: Vec<DataDashboardRefresh> = history
        .last
        .iter()
        .chain(history.refreshes.iter())
        .filter(|refresh| refresh.status.is_finished())
        .cloned()
        .collect();
    finished.sort_by_key(|refresh| std::cmp::Reverse(refresh_time_ms(refresh)));
    finished.into_iter().next()
}

/// The datasets kept after a read (`getNextFailedRefreshes`): each read with a finished refresh
/// as that refresh says - failing, or recovered when one that was failing completed - and each
/// not read, or with no refresh finished since, as it was. A dataset that recovered over an hour
/// ago, one with no refresh, and one no longer behind the tool's dashboards are not kept.
pub fn get_next_failed_refreshes(
    previous: &[DataBiFailedRefresh],
    datasets: &[DataBiDatasetRead],
    now: DateTime<Utc>,
) -> Vec<DataBiFailedRefresh> {
    let prev_map: HashMap<&str, &DataBiFailedRefresh> = previous
        .iter()
        .map(|refresh| (refresh.dataset_id.as_str(), refresh))
        .collect();
    let mut next: Vec<DataBiFailedRefresh> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for dataset in datasets {
        let dataset_id = dataset.dataset_id.to_lowercase();
        if dataset_id.is_empty() || !seen.insert(dataset_id.clone()) {
            continue;
        }
        let kept = prev_map.get(dataset_id.as_str()).copied();
        let as_it_was = kept.map(|kept| DataBiFailedRefresh {
            dataset_name: if dataset.name.is_empty() {
                kept.dataset_name.clone()
            } else {
                dataset.name.clone()
            },
            workspace: dataset
                .workspace
                .as_ref()
                .filter(|w| !w.is_empty())
                .cloned()
                .or_else(|| kept.workspace.clone()),
            ..kept.clone()
        });

        let finished = match &dataset.refresh {
            Some(None) => continue,
            None => None,
            Some(Some(history)) => get_latest_finished_refresh(Some(history)),
        };

        let Some(finished) = finished else {
            if let Some(as_it_was) = as_it_was {
                next.push(as_it_was);
            }
            continue;
        };

        if finished.status.is_failure() {
            next.push(DataBiFailedRefresh {
                dataset_name: if dataset.name.is_empty() {
                    dataset_id.clone()
                } else {
                    dataset.name.clone()
                },
                dataset_id,
                workspace: dataset.workspace.clone(),
                status: finished.status,
                failed_at: get_data_dashboard_refresh_time(Some(&finished)).map(str::to_string),
                error: finished.error.clone(),
                recovered_at: None,
            });
            continue;
        }

        // Completed: one that was failing has recovered, and is kept an hour more.
        if let Some(mut as_it_was) = as_it_was {
            if as_it_was.recovered_at.as_deref().is_none_or(str::is_empty) {
                as_it_was.recovered_at = Some(now.to_rfc3339_opts(SecondsFormat::Millis, true));
            }
            next.push(as_it_was);
        }
    }

    next.into_iter()
        .filter(|refresh| data_bi_refresh_failed_value(refresh, now).is_some())
        .take(MAX_DATA_BI_FAILED_REFRESHES)
        .collect()
}
