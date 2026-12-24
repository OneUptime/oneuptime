//! Whether a data product's data is fresh, by its SLA (Node's
//! `Types/DataObservability/DataProductFreshness`).
//!
//! A product promises fresh data by a time of day (UTC), "fresh by 07:00",
//! by a maximum age, "never older than 2 hours", or both. It is late when any
//! of its tables is; its data is as of the oldest last change among them. A
//! table never seen changing says nothing either way, nor does one whose
//! database is not watched, and a product none of whose tables says anything
//! is unknown.

use crate::data_observability::js::js_trim;
use chrono::{DateTime, Utc};

/// A day, in milliseconds.
const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;

/// A data product's status (`DataProductStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataProductStatus {
    /// No table is late.
    OnTime,
    /// A table is late.
    Late,
    /// No table has been seen changing.
    Unknown,
}

impl DataProductStatus {
    /// Node's word for it, as the product's row keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OnTime => "On Time",
            Self::Late => "Late",
            Self::Unknown => "Unknown",
        }
    }
}

/// A product's SLA (`DataProductSla`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataProductSla {
    /// Minutes after midnight UTC by which the day's data lands; none for none.
    pub fresh_by_minute_of_day: Option<i64>,
    /// How old the data may be, in minutes; none for no limit.
    pub max_data_age_in_minutes: Option<i64>,
}

/// `"07:00"` or `"7:00"` as minutes after midnight; none for anything else
/// (`parseTimeOfDay`: `^([01]?\d|2[0-3]):([0-5]\d)$` on the trimmed text).
pub fn parse_time_of_day(value: Option<&str>) -> Option<i64> {
    let (hours, minutes) = js_trim(value?).split_once(':')?;
    let is_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !is_digits(hours) || hours.len() > 2 || !is_digits(minutes) || minutes.len() != 2 {
        return None;
    }
    let hours: i64 = hours.parse().ok()?;
    let minutes: i64 = minutes.parse().ok()?;
    (hours <= 23 && minutes <= 59).then_some(hours * 60 + minutes)
}

/// A product's SLA as its row keeps it (`readDataProductSla`): the time of
/// day it is fresh by, and its maximum age in minutes (an integer column).
pub fn read_data_product_sla(
    fresh_by_time_of_day: Option<&str>,
    max_data_age_in_minutes: Option<i64>,
) -> DataProductSla {
    DataProductSla {
        fresh_by_minute_of_day: parse_time_of_day(fresh_by_time_of_day),
        max_data_age_in_minutes,
    }
}

/// When a table that last changed then stops being on time: the first moment
/// its data is too old, or the next day's deadline, which a change on an
/// earlier day misses (`getLateAt`). None when the SLA promises nothing.
pub fn late_at(last_changed_at: DateTime<Utc>, sla: &DataProductSla) -> Option<DateTime<Utc>> {
    let changed_ms = last_changed_at.timestamp_millis();
    let by_age = sla
        .max_data_age_in_minutes
        .map(|minutes| changed_ms + minutes * 60 * 1000);
    let by_deadline = sla.fresh_by_minute_of_day.map(|minute_of_day| {
        let midnight = changed_ms.div_euclid(DAY_IN_MS) * DAY_IN_MS;
        midnight + DAY_IN_MS + minute_of_day * 60 * 1000
    });
    let ms = match (by_age, by_deadline) {
        (Some(age), Some(deadline)) => age.min(deadline),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => return None,
    };
    DateTime::<Utc>::from_timestamp_millis(ms)
}

/// Whether a table that last changed then is late now; none when it was never
/// seen changing (`isTableLate`).
pub fn is_table_late(
    last_changed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    sla: &DataProductSla,
) -> Option<bool> {
    let last_changed_at = last_changed_at?;
    Some(late_at(last_changed_at, sla).is_some_and(|late_at| now >= late_at))
}

/// One of a product's tables (`DataProductTableFreshness`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataProductTable {
    /// The table's data asset.
    pub data_asset_id: String,
    /// When it was last seen changing.
    pub last_changed_at: Option<DateTime<Utc>>,
    /// Whether its database is watched and has read it since: nothing is known of one that is not,
    /// and the product is judged by the others.
    pub is_watched: bool,
}

/// A product's freshness (`DataProductFreshness`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataProductFreshness {
    /// Late, on time, or unknown.
    pub status: DataProductStatus,
    /// The tables that are late, in the order they were read.
    pub late_data_asset_ids: Vec<String>,
    /// The oldest last change among the tables seen changing.
    pub data_as_of: Option<DateTime<Utc>>,
    /// The tables never seen changing.
    pub unknown_count: usize,
}

/// A product's freshness, from its tables (`getDataProductFreshness`).
pub fn data_product_freshness(
    tables: &[DataProductTable],
    now: DateTime<Utc>,
    sla: &DataProductSla,
) -> DataProductFreshness {
    let mut late_data_asset_ids = Vec::new();
    let mut data_as_of: Option<DateTime<Utc>> = None;
    let mut unknown_count = 0;
    let mut known_count = 0;
    for table in tables.iter().filter(|table| table.is_watched) {
        let Some(changed_at) = table.last_changed_at else {
            unknown_count += 1;
            continue;
        };
        known_count += 1;
        if is_table_late(Some(changed_at), now, sla) == Some(true) {
            late_data_asset_ids.push(table.data_asset_id.clone());
        }
        if data_as_of.is_none_or(|as_of| changed_at < as_of) {
            data_as_of = Some(changed_at);
        }
    }
    let status = if !late_data_asset_ids.is_empty() {
        DataProductStatus::Late
    } else if known_count > 0 {
        DataProductStatus::OnTime
    } else {
        DataProductStatus::Unknown
    };
    DataProductFreshness {
        status,
        late_data_asset_ids,
        data_as_of,
        unknown_count,
    }
}
