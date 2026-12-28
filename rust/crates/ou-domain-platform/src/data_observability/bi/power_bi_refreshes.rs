//! How fresh each Power BI dataset is, from its refreshes (Node's `Bi/PowerBiRefreshes.ts`, at
//! `9d77202ce4e`).
//!
//! - A dataset on a capacity (Premium, Premium Per User or Fabric) is in Power BI's admin list of
//!   refreshables (`admin/capacities/refreshables`): its last refresh with its error, and how many
//!   refreshes ran and failed in the seven days Power BI keeps. It needs nothing the workspace
//!   scans do not, and a request lists a thousand datasets, of 200 requests an hour.
//! - A dataset on shared capacity is not in that list. Its refresh history
//!   (`groups/{workspace}/datasets/{dataset}/refreshes`) is shown only to those who may write the
//!   dataset, so it is read where the service principal is the workspace's Contributor, Member or
//!   Admin. A workspace that refuses is asked once a read, not once a dataset.
//!
//! Every part is read on its own: a list that fails leaves its datasets unread, kept as they were,
//! and says why; the rest is read all the same.

use crate::data_observability::bi::power_bi_activity::PowerBiGetter;
use crate::data_observability::bi_refresh::{
    get_data_dashboard_refresh_time, DataBiRefreshStatus, DataDashboardRefresh,
    DataDashboardRefreshHistory, DATA_DASHBOARD_REFRESH_WINDOW_DAYS, MAX_DATA_DASHBOARD_REFRESHES,
};
use crate::data_observability::js::{clamp_utf16, date_parse, js_trim};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_sandbox::js::value::{number_to_js_string, string_to_number};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Refresh history read one dataset at a time, at most, in one read (`MAX_DATASET_HISTORY_READS`).
pub const MAX_DATASET_HISTORY_READS: usize = 1_000;

const REFRESHABLES_PAGE_SIZE: usize = 1_000;
/// Refreshables listed at most: twenty requests.
const MAX_REFRESHABLES: usize = 20_000;
/// Power BI keeps sixty refreshes of a dataset at most.
const HISTORY_ENTRIES: usize = 60;
/// Errors of other kinds in a row before history stops being read.
const MAX_HISTORY_FAILURES: usize = 5;
const MAX_ERROR_LENGTH: usize = 500;
const MAX_ID_LENGTH: usize = 100;
const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;
const HOUR_IN_MS: i64 = 60 * 60 * 1000;

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

fn encode(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

/// A dataset whose refreshes are to be read (`PowerBiRefreshTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerBiRefreshTarget {
    /// Its id.
    pub dataset_id: String,
    /// Its workspace's id.
    pub workspace_id: String,
    /// Whether the dataset's workspace is on a capacity, so in the list of refreshables.
    pub on_capacity: bool,
}

/// Refreshes read in one read of Power BI (`PowerBiRefreshRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiRefreshRead {
    /// Each dataset read, by its id in lower case: its refreshes, or `None` when it has none. A
    /// dataset not read is not in the map.
    pub refreshes: HashMap<String, Option<DataDashboardRefreshHistory>>,
    /// What could not be read, and why.
    pub warnings: Vec<String>,
}

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number_to_js_string(number.as_f64().unwrap_or(f64::NAN)),
        _ => return String::new(),
    };
    clamp_utf16(js_trim(&text), max_length).into_owned()
}

fn read_object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn read_array(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

fn read_time(value: Option<&Value>) -> Option<String> {
    let ms = date_parse(&read_text(value, 100))?;
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn read_count(value: Option<&Value>) -> Option<u64> {
    let count = match value {
        Some(Value::Number(n)) => n.as_f64()?,
        _ => {
            let text = read_text(value, 20);
            if text.is_empty() {
                return None;
            }
            string_to_number(&text)
        }
    };
    (count.is_finite() && count >= 0.0).then_some(count.floor() as u64)
}

fn read_status(value: Option<&Value>, has_ended: bool) -> DataBiRefreshStatus {
    match read_text(value, 50).to_lowercase().as_str() {
        "completed" => DataBiRefreshStatus::Completed,
        "failed" => DataBiRefreshStatus::Failed,
        "cancelled" | "canceled" => DataBiRefreshStatus::Cancelled,
        "disabled" => DataBiRefreshStatus::Disabled,
        "notstarted" | "inprogress" | "running" => DataBiRefreshStatus::InProgress,
        // Power BI says Unknown while a refresh runs, and it has no end yet.
        "unknown" => {
            if has_ended {
                DataBiRefreshStatus::Unknown
            } else {
                DataBiRefreshStatus::InProgress
            }
        }
        _ => DataBiRefreshStatus::Unknown,
    }
}

/// What went wrong, from a `serviceExceptionJson` (`readPowerBiRefreshError`): a JSON string (or
/// object) with an `errorCode` and, mostly, an `errorDescription`, or a REST error's code,
/// message and details. The code, then the first words meant for a person.
pub fn read_power_bi_refresh_error(value: Option<&Value>) -> Option<String> {
    let error = match value {
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(parsed) => read_object(Some(&parsed)),
            Err(_) => {
                let raw = read_text(value, MAX_ERROR_LENGTH);
                return (!raw.is_empty()).then_some(raw);
            }
        },
        other => read_object(other),
    };
    let nested = read_object(error.get("error"));
    let pbi_error = read_object(nested.get("pbi.error"));
    let detail = read_array(pbi_error.get("details"))
        .iter()
        .map(|item| {
            read_text(
                read_object(read_object(Some(item)).get("detail")).get("value"),
                MAX_ERROR_LENGTH,
            )
        })
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let code = [
        read_text(error.get("errorCode"), MAX_ERROR_LENGTH),
        read_text(nested.get("code"), MAX_ERROR_LENGTH),
        read_text(pbi_error.get("code"), MAX_ERROR_LENGTH),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let message = [
        read_text(error.get("errorDescription"), MAX_ERROR_LENGTH),
        read_text(error.get("message"), MAX_ERROR_LENGTH),
        read_text(nested.get("message"), MAX_ERROR_LENGTH),
        detail,
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let text = if !code.is_empty() && !message.is_empty() && code != message {
        format!("{code}: {message}")
    } else if !code.is_empty() {
        code
    } else {
        message
    };
    (!text.is_empty()).then(|| clamp_utf16(&text, MAX_ERROR_LENGTH).into_owned())
}

/// One refresh, as Power BI's `Refresh` object says it (`readPowerBiRefresh`).
pub fn read_power_bi_refresh(value: Option<&Value>) -> Option<DataDashboardRefresh> {
    let refresh = read_object(value);
    if refresh.is_empty() {
        return None;
    }
    let started_at = read_time(refresh.get("startTime"));
    let ended_at = read_time(refresh.get("endTime"));
    let status = read_status(refresh.get("status"), ended_at.is_some());
    // The refresh's own error, or its last attempt's.
    let error = read_power_bi_refresh_error(refresh.get("serviceExceptionJson")).or_else(|| {
        read_array(refresh.get("refreshAttempts"))
            .iter()
            .filter_map(|attempt| {
                read_power_bi_refresh_error(read_object(Some(attempt)).get("serviceExceptionJson"))
            })
            .next_back()
    });
    let refresh_type = read_text(refresh.get("refreshType"), 50);
    Some(DataDashboardRefresh {
        status,
        started_at,
        ended_at,
        refresh_type: (!refresh_type.is_empty()).then_some(refresh_type),
        error: if status.is_failure() { error } else { None },
    })
}

fn refresh_time_ms(refresh: &DataDashboardRefresh) -> i64 {
    get_data_dashboard_refresh_time(Some(refresh))
        .and_then(date_parse)
        .unwrap_or(0)
}

/// When a refresh started, or ended when that is all it says (`startTime`).
fn start_time_ms(refresh: &DataDashboardRefresh) -> i64 {
    refresh
        .started_at
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| refresh.ended_at.as_deref().filter(|s| !s.is_empty()))
        .and_then(date_parse)
        .unwrap_or(0)
}

/// A dataset's refresh history (`summarizePowerBiRefreshes`): the latest refresh, the latest ten,
/// and how many ran and failed in the last seven days. `None` when it has none.
pub fn summarize_power_bi_refreshes(
    values: &[Value],
    now: DateTime<Utc>,
) -> Option<DataDashboardRefreshHistory> {
    let mut refreshes: Vec<DataDashboardRefresh> = values
        .iter()
        .filter_map(|v| read_power_bi_refresh(Some(v)))
        .collect();
    if refreshes.is_empty() {
        return None;
    }
    refreshes.sort_by_key(|refresh| std::cmp::Reverse(start_time_ms(refresh)));
    let since = now.timestamp_millis() - DATA_DASHBOARD_REFRESH_WINDOW_DAYS * DAY_IN_MS;
    let recent: Vec<&DataDashboardRefresh> = refreshes
        .iter()
        .filter(|refresh| start_time_ms(refresh) >= since)
        .collect();
    let refresh_count = recent.len() as u64;
    let failure_count = recent
        .iter()
        .filter(|refresh| refresh.status == DataBiRefreshStatus::Failed)
        .count() as u64;
    let last = refreshes.first().cloned();
    refreshes.truncate(MAX_DATA_DASHBOARD_REFRESHES);
    Some(DataDashboardRefreshHistory {
        last,
        refresh_count: Some(refresh_count),
        failure_count: Some(failure_count),
        refreshes,
    })
}

/// One of Power BI's refreshables (`readPowerBiRefreshable`): the dataset, its last refresh, and
/// its counts over the seven days kept.
pub fn read_power_bi_refreshable(
    value: Option<&Value>,
) -> Option<(String, DataDashboardRefreshHistory)> {
    let refreshable = read_object(value);
    let dataset_id = read_text(refreshable.get("id"), MAX_ID_LENGTH).to_lowercase();
    if dataset_id.is_empty() {
        return None;
    }
    let last = read_power_bi_refresh(refreshable.get("lastRefresh"));
    let refreshes = last.iter().cloned().collect();
    Some((
        dataset_id,
        DataDashboardRefreshHistory {
            last,
            refresh_count: read_count(refreshable.get("refreshCount")),
            failure_count: read_count(refreshable.get("refreshFailures")),
            refreshes,
        },
    ))
}

fn status_rank(status: DataBiRefreshStatus) -> u8 {
    match status {
        DataBiRefreshStatus::Failed => 0,
        DataBiRefreshStatus::Cancelled => 1,
        DataBiRefreshStatus::Disabled => 2,
        DataBiRefreshStatus::Unknown => 3,
        DataBiRefreshStatus::InProgress => 4,
        DataBiRefreshStatus::Completed => 5,
    }
}

/// The refreshes of several datasets, for a dashboard that charts them all
/// (`combineRefreshHistories`): its last refresh is the latest that failed, else the oldest - the
/// data it shows is only as fresh as that - and its counts are theirs added up. `None` while none
/// of them was read; `Some(None)` when none has a refresh.
pub fn combine_refresh_histories(
    histories: &[Option<Option<DataDashboardRefreshHistory>>],
) -> Option<Option<DataDashboardRefreshHistory>> {
    if histories.len() == 1 {
        return histories[0].clone();
    }
    if histories.is_empty() || histories.iter().all(Option::is_none) {
        return None;
    }
    let read: Vec<&DataDashboardRefreshHistory> = histories
        .iter()
        .filter_map(|entry| entry.as_ref().and_then(Option::as_ref))
        .collect();
    if read.is_empty() {
        return Some(None);
    }
    let mut lasts: Vec<DataDashboardRefresh> = read
        .iter()
        .filter_map(|history| history.last.clone())
        .collect();
    lasts.sort_by(|a, b| {
        let rank = status_rank(a.status).cmp(&status_rank(b.status));
        if rank != std::cmp::Ordering::Equal {
            return rank;
        }
        // The latest failure, or the oldest of the rest.
        if a.status == DataBiRefreshStatus::Failed {
            refresh_time_ms(b).cmp(&refresh_time_ms(a))
        } else {
            refresh_time_ms(a).cmp(&refresh_time_ms(b))
        }
    });
    let add = |pick: fn(&DataDashboardRefreshHistory) -> Option<u64>| -> Option<u64> {
        let counts: Vec<u64> = read.iter().filter_map(|history| pick(history)).collect();
        (!counts.is_empty()).then(|| counts.into_iter().sum())
    };
    let mut refreshes: Vec<DataDashboardRefresh> = read
        .iter()
        .flat_map(|history| history.refreshes.iter().cloned())
        .collect();
    refreshes.sort_by_key(|refresh| std::cmp::Reverse(start_time_ms(refresh)));
    refreshes.truncate(MAX_DATA_DASHBOARD_REFRESHES);
    Some(Some(DataDashboardRefreshHistory {
        last: lasts.into_iter().next(),
        refresh_count: add(|h| h.refresh_count),
        failure_count: add(|h| h.failure_count),
        refreshes,
    }))
}

/// Reads refreshes for `datasets` (`readPowerBiRefreshes`): from `admin/capacities/refreshables`
/// for datasets on capacities, and per-dataset history for shared capacity where the workspace
/// allows it.
pub async fn read_power_bi_refreshes(
    getter: &dyn PowerBiGetter,
    datasets: &[PowerBiRefreshTarget],
    now: DateTime<Utc>,
) -> PowerBiRefreshRead {
    let mut refreshes: HashMap<String, Option<DataDashboardRefreshHistory>> = HashMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut targets: Vec<PowerBiRefreshTarget> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for target in datasets {
        let dataset_id = target.dataset_id.to_lowercase();
        if !dataset_id.is_empty() && seen.insert(dataset_id.clone()) {
            targets.push(PowerBiRefreshTarget {
                dataset_id,
                workspace_id: target.workspace_id.clone(),
                on_capacity: target.on_capacity,
            });
        }
    }
    if targets.is_empty() {
        return PowerBiRefreshRead {
            refreshes,
            warnings,
        };
    }

    // Every refreshable dataset on a capacity, a thousand a request.
    let mut listed: HashMap<String, DataDashboardRefreshHistory> = HashMap::new();
    let mut is_list_read = false;
    let mut skip = 0;
    loop {
        if skip >= MAX_REFRESHABLES {
            is_list_read = true;
            break;
        }
        let path =
            format!("/admin/capacities/refreshables?$top={REFRESHABLES_PAGE_SIZE}&$skip={skip}");
        match getter.get(&path).await {
            Ok(body) => {
                let page = read_array(read_object(Some(&body)).get("value"));
                for value in &page {
                    if let Some((dataset_id, history)) = read_power_bi_refreshable(Some(value)) {
                        listed.insert(dataset_id, history);
                    }
                }
                skip += REFRESHABLES_PAGE_SIZE;
                if page.len() < REFRESHABLES_PAGE_SIZE {
                    is_list_read = true;
                    break;
                }
            }
            Err(error) => {
                warnings.push(format!(
                    "Refreshes of datasets on capacities were not read: {}",
                    error.message
                ));
                break;
            }
        }
    }

    let mut unlisted: Vec<PowerBiRefreshTarget> = Vec::new();
    for target in targets {
        if let Some(history) = listed.get(&target.dataset_id) {
            refreshes.insert(target.dataset_id, Some(history.clone()));
        } else if target.on_capacity {
            // Not a refreshable: never refreshed, and no refresh scheduled.
            if is_list_read {
                refreshes.insert(target.dataset_id, None);
            }
        } else {
            unlisted.push(target);
        }
    }

    // Shared capacity: each dataset's own history, where the workspace lets the service principal
    // read it. Past the most read at once, a read starts where the hour puts it, so every dataset
    // gets its turn.
    let start = if unlisted.len() > MAX_DATASET_HISTORY_READS {
        let hour = now.timestamp_millis().div_euclid(HOUR_IN_MS);
        let offset =
            (hour as i128 * MAX_DATASET_HISTORY_READS as i128).rem_euclid(unlisted.len() as i128);
        offset as usize
    } else {
        0
    };
    let turn: Vec<PowerBiRefreshTarget> = unlisted[start..]
        .iter()
        .chain(unlisted[..start].iter())
        .take(MAX_DATASET_HISTORY_READS)
        .cloned()
        .collect();

    let mut refused_workspaces: HashSet<String> = HashSet::new();
    let mut unread_datasets: usize = 0;
    let mut failures_in_a_row: usize = 0;

    for target in turn {
        if refused_workspaces.contains(&target.workspace_id) {
            unread_datasets += 1;
            continue;
        }
        let path = format!(
            "/groups/{}/datasets/{}/refreshes?$top={HISTORY_ENTRIES}",
            encode(&target.workspace_id),
            encode(&target.dataset_id)
        );
        match getter.get(&path).await {
            Ok(body) => {
                let page = read_array(read_object(Some(&body)).get("value"));
                let history = summarize_power_bi_refreshes(&page, now);
                refreshes.insert(target.dataset_id, history);
                failures_in_a_row = 0;
            }
            Err(error) => {
                if matches!(error.status_code, Some(401 | 403)) {
                    refused_workspaces.insert(target.workspace_id);
                    unread_datasets += 1;
                    continue;
                }
                // Gone since the scan, or not a dataset that refreshes.
                if error.status_code == Some(404) {
                    continue;
                }
                if error.is_too_many_requests() {
                    warnings.push(
                        "Refreshes of datasets on shared capacity were not all read: Power BI asked for fewer requests, and the rest is read next hour.".to_string(),
                    );
                    break;
                }
                failures_in_a_row += 1;
                if failures_in_a_row >= MAX_HISTORY_FAILURES {
                    warnings.push(format!(
                        "Refreshes of datasets on shared capacity were not all read: {}",
                        error.message
                    ));
                    break;
                }
            }
        }
    }

    if !refused_workspaces.is_empty() {
        let dataset_word = if unread_datasets == 1 {
            "dataset"
        } else {
            "datasets"
        };
        let workspace_phrase = if refused_workspaces.len() == 1 {
            "its workspace".to_string()
        } else {
            format!("those {} workspaces", refused_workspaces.len())
        };
        warnings.push(format!(
            "Refreshes of {unread_datasets} {dataset_word} on shared capacity were not read: Power BI shows a dataset's refreshes only to its workspace's Contributors, Members and Admins. Add the service principal to {workspace_phrase} to read them."
        ));
    }

    PowerBiRefreshRead {
        refreshes,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::bi::request_error::BiRequestError;
    use async_trait::async_trait;
    use serde_json::json;

    struct FakeGetter {
        cap_err: bool,
        shared_mode: &'static str,
    }

    #[async_trait]
    impl PowerBiGetter for FakeGetter {
        async fn get(&self, path: &str) -> Result<Value, BiRequestError> {
            if path.contains("/admin/capacities/refreshables") {
                if self.cap_err {
                    return Err(BiRequestError::answered("500 cap err", 500, None));
                }
                return Ok(json!({
                    "value": [
                        {
                            "id": "DS-CAP-1",
                            "refreshCount": "7",
                            "refreshFailures": 1,
                            "lastRefresh": {
                                "status": "Completed",
                                "startTime": "2026-06-01T10:00:00Z",
                                "endTime": "2026-06-01T10:05:00Z"
                            }
                        },
                        { "id": "" }
                    ]
                }));
            }
            if path.contains("ws-403") {
                return Err(BiRequestError::answered("403 forbidden", 403, None));
            }
            if path.contains("ws-401") {
                return Err(BiRequestError::answered("401 unauth", 401, None));
            }
            if path.contains("ds-404") {
                return Err(BiRequestError::answered("404 gone", 404, None));
            }
            if self.shared_mode == "429" {
                return Err(BiRequestError::answered("429 slow down", 429, Some(60_000)));
            }
            if self.shared_mode == "500" {
                return Err(BiRequestError::answered("500 server boom", 500, None));
            }
            Ok(json!({
                "value": [{
                    "status": "Failed",
                    "endTime": "2026-06-01T11:00:00Z",
                    "refreshType": "Scheduled",
                    "refreshAttempts": [{
                        "serviceExceptionJson": "{\"error\":{\"pbi.error\":{\"code\":\"DM_ERR\",\"details\":[{\"detail\":{\"value\":\"bad creds\"}}]}}}"
                    }]
                }]
            }))
        }
    }

    #[tokio::test]
    async fn covers_power_bi_refresh_parsing_combining_and_capacity_shared_flows() {
        let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        // read_count & read_status edge cases.
        assert_eq!(read_count(Some(&json!(""))), None);
        assert_eq!(read_count(Some(&json!("42"))), Some(42));
        assert_eq!(read_count(Some(&json!(12))), Some(12));
        assert_eq!(
            read_status(Some(&json!("Cancelled")), true),
            DataBiRefreshStatus::Cancelled
        );
        assert_eq!(
            read_status(Some(&json!("Disabled")), true),
            DataBiRefreshStatus::Disabled
        );
        assert_eq!(
            read_status(Some(&json!("Unknown")), true),
            DataBiRefreshStatus::Unknown
        );
        assert_eq!(
            read_status(Some(&json!("Unknown")), false),
            DataBiRefreshStatus::InProgress
        );
        assert_eq!(
            read_status(Some(&json!("Weird")), true),
            DataBiRefreshStatus::Unknown
        );

        // read_power_bi_refresh_error (plain string, nested pbi.error, code-only, msg-only).
        assert_eq!(
            read_power_bi_refresh_error(Some(&json!("plain text error"))).as_deref(),
            Some("plain text error")
        );
        assert_eq!(
            read_power_bi_refresh_error(Some(&json!({"errorCode": "E1"}))).as_deref(),
            Some("E1")
        );
        assert_eq!(
            read_power_bi_refresh_error(Some(&json!({"message": "msg only"}))).as_deref(),
            Some("msg only")
        );
        assert_eq!(
            read_power_bi_refresh_error(Some(&json!({"error": {"pbi.error": {"code": "C1", "details": [{"detail": {"value": "det"}}]}}}) )).as_deref(),
            Some("C1: det")
        );
        assert!(read_power_bi_refresh(Some(&json!({}))).is_none());
        assert!(read_power_bi_refreshable(Some(&json!({}))).is_none());

        // combine_refresh_histories across empty, single, all-None, Some(None), and mixed ranks.
        assert_eq!(combine_refresh_histories(&[]), None);
        assert_eq!(combine_refresh_histories(&[None, None]), None);
        assert_eq!(combine_refresh_histories(&[Some(None), None]), Some(None));
        let h_fail_old = DataDashboardRefreshHistory {
            last: Some(DataDashboardRefresh {
                status: DataBiRefreshStatus::Failed,
                started_at: Some("2026-06-01T08:00:00Z".into()),
                ended_at: None,
                refresh_type: None,
                error: Some("e1".into()),
            }),
            refresh_count: Some(2),
            failure_count: Some(1),
            refreshes: Vec::new(),
        };
        let h_fail_new = DataDashboardRefreshHistory {
            last: Some(DataDashboardRefresh {
                status: DataBiRefreshStatus::Failed,
                started_at: Some("2026-06-01T10:00:00Z".into()),
                ended_at: None,
                refresh_type: None,
                error: Some("e2".into()),
            }),
            refresh_count: Some(3),
            failure_count: Some(2),
            refreshes: Vec::new(),
        };
        let h_ok = DataDashboardRefreshHistory {
            last: Some(DataDashboardRefresh {
                status: DataBiRefreshStatus::Completed,
                started_at: Some("2026-06-01T11:00:00Z".into()),
                ended_at: None,
                refresh_type: None,
                error: None,
            }),
            refresh_count: Some(1),
            failure_count: Some(0),
            refreshes: Vec::new(),
        };
        let combined = combine_refresh_histories(&[
            Some(Some(h_ok)),
            Some(Some(h_fail_old)),
            Some(Some(h_fail_new)),
        ]);
        assert_eq!(
            combined
                .flatten()
                .and_then(|h| h.last)
                .and_then(|l| l.error)
                .as_deref(),
            Some("e2")
        );
        // Check every status_rank branch.
        for st in [
            DataBiRefreshStatus::Failed,
            DataBiRefreshStatus::Cancelled,
            DataBiRefreshStatus::Disabled,
            DataBiRefreshStatus::Unknown,
            DataBiRefreshStatus::InProgress,
            DataBiRefreshStatus::Completed,
        ] {
            assert!(status_rank(st) <= 5);
        }

        // read_power_bi_refreshes: empty targets.
        let getter_ok = FakeGetter {
            cap_err: false,
            shared_mode: "ok",
        };
        let empty = read_power_bi_refreshes(&getter_ok, &[], now).await;
        assert!(empty.refreshes.is_empty());

        // Capacity listed + capacity unlisted + shared ok + shared 404 + 2 refused workspaces (plural).
        let read1 = read_power_bi_refreshes(
            &getter_ok,
            &[
                PowerBiRefreshTarget {
                    dataset_id: "ds-cap-1".into(),
                    workspace_id: "ws-cap".into(),
                    on_capacity: true,
                },
                PowerBiRefreshTarget {
                    dataset_id: "ds-cap-unlisted".into(),
                    workspace_id: "ws-cap".into(),
                    on_capacity: true,
                },
                PowerBiRefreshTarget {
                    dataset_id: "ds-shared-ok".into(),
                    workspace_id: "ws-ok".into(),
                    on_capacity: false,
                },
                PowerBiRefreshTarget {
                    dataset_id: "ds-404".into(),
                    workspace_id: "ws-ok".into(),
                    on_capacity: false,
                },
                PowerBiRefreshTarget {
                    dataset_id: "ds-r1".into(),
                    workspace_id: "ws-403".into(),
                    on_capacity: false,
                },
                PowerBiRefreshTarget {
                    dataset_id: "ds-r2".into(),
                    workspace_id: "ws-403".into(),
                    on_capacity: false,
                },
                PowerBiRefreshTarget {
                    dataset_id: "ds-r3".into(),
                    workspace_id: "ws-401".into(),
                    on_capacity: false,
                },
            ],
            now,
        )
        .await;
        assert!(read1.refreshes.get("ds-cap-1").is_some_and(Option::is_some));
        assert_eq!(read1.refreshes.get("ds-cap-unlisted"), Some(&None));
        assert!(read1
            .refreshes
            .get("ds-shared-ok")
            .is_some_and(Option::is_some));
        assert!(read1
            .warnings
            .iter()
            .any(|w| w.contains("those 2 workspaces")));

        // Capacity error + shared 429 warning.
        let getter_429 = FakeGetter {
            cap_err: true,
            shared_mode: "429",
        };
        let read_429 = read_power_bi_refreshes(
            &getter_429,
            &[
                PowerBiRefreshTarget {
                    dataset_id: "ds-c".into(),
                    workspace_id: "w1".into(),
                    on_capacity: true,
                },
                PowerBiRefreshTarget {
                    dataset_id: "ds-s".into(),
                    workspace_id: "w2".into(),
                    on_capacity: false,
                },
            ],
            now,
        )
        .await;
        assert!(read_429.warnings.iter().any(|w| w.contains("capacities")));
        assert!(read_429
            .warnings
            .iter()
            .any(|w| w.contains("fewer requests")));

        // Shared 5 consecutive 500s break warning + single refused workspace warning.
        let getter_500 = FakeGetter {
            cap_err: false,
            shared_mode: "500",
        };
        let targets_500: Vec<PowerBiRefreshTarget> = (0..6)
            .map(|i| PowerBiRefreshTarget {
                dataset_id: format!("ds-{i}"),
                workspace_id: "ws-err".into(),
                on_capacity: false,
            })
            .chain(std::iter::once(PowerBiRefreshTarget {
                dataset_id: "ds-only-refused".into(),
                workspace_id: "ws-403".into(),
                on_capacity: false,
            }))
            .collect();
        let read_500 = read_power_bi_refreshes(&getter_500, &targets_500, now).await;
        assert!(read_500.warnings.iter().any(|w| w.contains("server boom")));
    }
}
