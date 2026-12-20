//! A dashboard's views, counted over the last 28 days (Node's `Bi/BiUsage.ts`, at `9d77202ce4e`).
//!
//! A tool's activity log is read an hour at a time ([`super::power_bi_activity`]), and what each
//! hour says - who viewed which dashboard, and how often - is added to the dashboard's ledger: its
//! views by day, and each viewer's views by day. The ledger says which hours it holds, so an hour
//! read twice is added once: the tool's range of hours read is kept after its dashboards are, and
//! a read that stopped in between reads those hours again. Days older than the window are dropped
//! as they pass, and the views, viewers and top viewers shown are counted from what is left.

use crate::data_observability::bi_refresh::{
    DataDashboardUsageSummary, DataDashboardViewer, DATA_DASHBOARD_USAGE_WINDOW_DAYS,
    MAX_DATA_DASHBOARD_TOP_VIEWERS,
};
use crate::data_observability::js::date_parse;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// The most viewers a ledger keeps, the latest first (`MAX_LEDGER_VIEWERS`): views by day stay
/// exact, and a dashboard opened by more people than this counts this many.
pub const MAX_LEDGER_VIEWERS: usize = 500;

const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;
/// Usage counted from less than this much of the window says since when (`SINCE_SLACK_IN_MS`).
const SINCE_SLACK_IN_MS: i64 = DAY_IN_MS;

/// One viewer's views of one dashboard in one hour (`BiViewTally`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiViewTally {
    /// The dashboard, by its id in the tool.
    pub external_id: String,
    /// As the tool names them, in lower case; empty when it names nobody.
    pub viewer: String,
    /// The hour's start: `2026-11-09T10:00:00.000Z`.
    pub hour: String,
    /// How many times they opened it in this hour.
    pub views: u64,
    /// When they last opened it in this hour (ISO).
    pub last_viewed_at: String,
}

/// Hours read, from one hour's start up to another's: `[from, until)` (`BiUsageRange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiUsageRange {
    /// First hour's start (ISO).
    pub from: String,
    /// End of the last hour (ISO).
    pub until: String,
}

/// Views read in one read of a tool (`BiUsageRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiUsageRead {
    /// The hours read before: what every dashboard's ledger holds already.
    pub previous: BiUsageRange,
    /// The hours read now, those before included.
    pub range: BiUsageRange,
    /// The views counted in the hours read now.
    pub tallies: Vec<BiViewTally>,
}

/// One viewer's entry in a dashboard's ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiUsageViewerEntry {
    /// When they last opened it (ISO).
    pub last_viewed_at: String,
    /// Views by UTC day: `{ "2026-11-09": 12 }`.
    pub days: BTreeMap<String, u64>,
}

/// A dashboard's views ledger, kept as JSON (`BiUsageLedger`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiUsageLedger {
    /// First hour held (ISO).
    pub from: Option<String>,
    /// End of the last hour held (ISO).
    pub until: Option<String>,
    /// Latest view time (ISO).
    pub last_viewed_at: Option<String>,
    /// Views by UTC day: `{ "2026-11-09": 12 }`.
    pub days: BTreeMap<String, u64>,
    /// Each viewer's views by UTC day.
    pub viewers: BTreeMap<String, BiUsageViewerEntry>,
}

impl BiUsageLedger {
    /// As `DataDashboard.usageLedger` keeps it.
    pub fn to_json(&self) -> Value {
        let mut days = Map::new();
        for (day, count) in &self.days {
            days.insert(day.clone(), json!(count));
        }
        let mut viewers = Map::new();
        for (viewer, entry) in &self.viewers {
            let mut viewer_days = Map::new();
            for (day, count) in &entry.days {
                viewer_days.insert(day.clone(), json!(count));
            }
            viewers.insert(
                viewer.clone(),
                json!({
                    "lastViewedAt": entry.last_viewed_at,
                    "days": Value::Object(viewer_days),
                }),
            );
        }
        json!({
            "from": self.from,
            "until": self.until,
            "lastViewedAt": self.last_viewed_at,
            "days": Value::Object(days),
            "viewers": Value::Object(viewers),
        })
    }
}

/// What a ledger says of the last 28 days (`BiUsageSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiUsageSummary {
    /// Total views in the last 28 days.
    pub view_count: u64,
    /// Distinct viewers in the last 28 days.
    pub viewer_count: usize,
    /// Latest view time.
    pub last_viewed_at: Option<DateTime<Utc>>,
    /// Who views most, and since when while the window is still filling in.
    pub summary: DataDashboardUsageSummary,
}

fn is_day_key(day: &str) -> bool {
    let bytes = day.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn read_time_str(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    date_parse(text).map(|_| text.to_string())
}

fn time_ms(value: &str) -> i64 {
    date_parse(value).unwrap_or(0)
}

fn read_days(value: Option<&Value>) -> BTreeMap<String, u64> {
    let mut days = BTreeMap::new();
    let Some(map) = value.and_then(Value::as_object) else {
        return days;
    };
    for (day, views) in map {
        if !is_day_key(day) {
            continue;
        }
        let Some(number) = views.as_f64() else {
            continue;
        };
        if number.is_finite() && number > 0.0 {
            days.insert(day.clone(), number.floor() as u64);
        }
    }
    days
}

/// An empty ledger (`emptyBiUsageLedger`).
pub fn empty_bi_usage_ledger() -> BiUsageLedger {
    BiUsageLedger::default()
}

/// A ledger as kept, or an empty one (`readBiUsageLedger`): nothing kept is trusted to fit.
pub fn read_bi_usage_ledger(value: Option<&Value>) -> BiUsageLedger {
    let Some(kept) = value.and_then(Value::as_object) else {
        return empty_bi_usage_ledger();
    };
    let mut viewers = BTreeMap::new();
    if let Some(kept_viewers) = kept.get("viewers").and_then(Value::as_object) {
        for (viewer, entry) in kept_viewers {
            if viewer.is_empty() {
                continue;
            }
            let Some(item) = entry.as_object() else {
                continue;
            };
            let Some(last_viewed_at) = read_time_str(item.get("lastViewedAt")) else {
                continue;
            };
            viewers.insert(
                viewer.clone(),
                BiUsageViewerEntry {
                    last_viewed_at,
                    days: read_days(item.get("days")),
                },
            );
        }
    }
    let from = read_time_str(kept.get("from"));
    let until = read_time_str(kept.get("until"));
    let (from, until) = match (from, until) {
        (Some(from), Some(until)) => (Some(from), Some(until)),
        _ => (None, None),
    };
    BiUsageLedger {
        from,
        until,
        last_viewed_at: read_time_str(kept.get("lastViewedAt")),
        days: read_days(kept.get("days")),
        viewers,
    }
}

fn utc_day(at_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(at_ms)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// The first day counted: 28 days with today's (`getWindowStartDay`).
fn window_start_day(now: DateTime<Utc>) -> String {
    utc_day(now.timestamp_millis() - (DATA_DASHBOARD_USAGE_WINDOW_DAYS - 1) * DAY_IN_MS)
}

fn later(a: Option<&str>, b: &str) -> String {
    match a {
        Some(prev) if time_ms(prev) >= time_ms(b) => prev.to_string(),
        _ => b.to_string(),
    }
}

/// A dashboard's ledger with a read's hours added (`mergeBiUsage`): each tally of an hour the
/// ledger does not hold yet. A ledger that does not hold every hour read before - a dashboard new
/// to the tool, or one kept when the tool's range started over - is taken as holding exactly
/// those: the dashboard was not there to be viewed, or its views then are gone from the window.
pub fn merge_bi_usage(
    ledger: &BiUsageLedger,
    read: &BiUsageRead,
    tallies: &[BiViewTally],
    now: DateTime<Utc>,
) -> BiUsageLedger {
    let prev_from_ms = time_ms(&read.previous.from);
    let prev_until_ms = time_ms(&read.previous.until);
    let holds_previous = match (ledger.from.as_deref(), ledger.until.as_deref()) {
        (Some(f), Some(u)) => time_ms(f) <= prev_from_ms && time_ms(u) >= prev_until_ms,
        _ => false,
    };
    let from = if holds_previous {
        ledger
            .from
            .clone()
            .unwrap_or_else(|| read.previous.from.clone())
    } else {
        read.previous.from.clone()
    };
    let until = if holds_previous {
        ledger
            .until
            .clone()
            .unwrap_or_else(|| read.previous.until.clone())
    } else {
        read.previous.until.clone()
    };
    let from_ms = time_ms(&from);
    let until_ms = time_ms(&until);

    let mut next = BiUsageLedger {
        from: Some(from.clone()),
        until: Some(until.clone()),
        last_viewed_at: ledger.last_viewed_at.clone(),
        days: ledger.days.clone(),
        viewers: ledger.viewers.clone(),
    };

    for tally in tallies {
        let Some(hour_ms) = date_parse(&tally.hour) else {
            continue;
        };
        if tally.views == 0
            || date_parse(&tally.last_viewed_at).is_none()
            || (hour_ms >= from_ms && hour_ms < until_ms)
        {
            continue;
        }
        let day = utc_day(hour_ms);
        *next.days.entry(day.clone()).or_insert(0) += tally.views;
        next.last_viewed_at = Some(later(next.last_viewed_at.as_deref(), &tally.last_viewed_at));
        if !tally.viewer.is_empty() {
            let entry =
                next.viewers
                    .entry(tally.viewer.clone())
                    .or_insert_with(|| BiUsageViewerEntry {
                        last_viewed_at: tally.last_viewed_at.clone(),
                        days: BTreeMap::new(),
                    });
            *entry.days.entry(day).or_insert(0) += tally.views;
            entry.last_viewed_at = later(Some(&entry.last_viewed_at), &tally.last_viewed_at);
        }
    }

    next.from = Some(if time_ms(&read.range.from) < from_ms {
        read.range.from.clone()
    } else {
        from
    });
    next.until = Some(if time_ms(&read.range.until) > until_ms {
        read.range.until.clone()
    } else {
        until
    });

    // Days that left the window are dropped, and viewers with none left.
    let first_day = window_start_day(now);
    next.days
        .retain(|day, _| day.as_str() >= first_day.as_str());
    next.viewers.retain(|_, entry| {
        entry
            .days
            .retain(|day, _| day.as_str() >= first_day.as_str());
        !entry.days.is_empty()
    });

    if next.viewers.len() > MAX_LEDGER_VIEWERS {
        let mut by_recency: Vec<(String, i64)> = next
            .viewers
            .iter()
            .map(|(viewer, entry)| (viewer.clone(), time_ms(&entry.last_viewed_at)))
            .collect();
        by_recency.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        for (viewer, _) in by_recency.into_iter().skip(MAX_LEDGER_VIEWERS) {
            next.viewers.remove(&viewer);
        }
    }

    next
}

fn sum_days(days: &BTreeMap<String, u64>, first_day: &str) -> u64 {
    days.iter()
        .filter(|(day, _)| day.as_str() >= first_day)
        .map(|(_, count)| *count)
        .sum()
}

/// What a ledger says of the last 28 days (`summarizeBiUsage`): views, viewers, the latest view,
/// and who views most.
pub fn summarize_bi_usage(ledger: &BiUsageLedger, now: DateTime<Utc>) -> BiUsageSummary {
    let first_day = window_start_day(now);
    let mut viewers: Vec<DataDashboardViewer> = Vec::new();
    for (viewer, entry) in &ledger.viewers {
        let views = sum_days(&entry.days, &first_day);
        if views > 0 {
            viewers.push(DataDashboardViewer {
                viewer: viewer.clone(),
                views,
                last_viewed_at: entry.last_viewed_at.clone(),
            });
        }
    }
    viewers.sort_by(|a, b| {
        b.views
            .cmp(&a.views)
            .then_with(|| time_ms(&b.last_viewed_at).cmp(&time_ms(&a.last_viewed_at)))
    });
    let window_start = now.timestamp_millis() - DATA_DASHBOARD_USAGE_WINDOW_DAYS * DAY_IN_MS;
    let since = ledger
        .from
        .as_deref()
        .filter(|from| time_ms(from) > window_start + SINCE_SLACK_IN_MS)
        .map(str::to_string);
    let viewer_count = viewers.len();
    viewers.truncate(MAX_DATA_DASHBOARD_TOP_VIEWERS);
    BiUsageSummary {
        view_count: sum_days(&ledger.days, &first_day),
        viewer_count,
        last_viewed_at: ledger
            .last_viewed_at
            .as_deref()
            .and_then(date_parse)
            .and_then(DateTime::<Utc>::from_timestamp_millis),
        summary: DataDashboardUsageSummary {
            since,
            top_viewers: viewers,
        },
    }
}

/// A read's tallies, by the dashboard they are of (`groupBiViewTallies`).
pub fn group_bi_view_tallies(tallies: &[BiViewTally]) -> HashMap<String, Vec<BiViewTally>> {
    let mut grouped: HashMap<String, Vec<BiViewTally>> = HashMap::new();
    for tally in tallies {
        grouped
            .entry(tally.external_id.clone())
            .or_default()
            .push(tally.clone());
    }
    grouped
}
