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
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::HashSet;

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
