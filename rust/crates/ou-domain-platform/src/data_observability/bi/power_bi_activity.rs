//! Who opens each Power BI report and dashboard, from its activity log (Node's
//! `Bi/PowerBiActivity.ts`, at `9d77202ce4e`).
//!
//! Power BI's admin activity events API (`admin/activityevents`) lists what everyone in the
//! tenant did. It is read the way it allows:
//!
//! - A request covers one UTC day at most, and only the last 28 days. Power BI splits a request
//!   into its hours anyway - each hour a page of its own, empty or not - so it is read an hour a
//!   request.
//! - 200 requests an hour. A read sends at most 100, so a Read Now in the same hour as the hourly
//!   read still fits.
//! - An event can take up to an hour to appear, so the newest hour read is the one that ended an
//!   hour ago.
//! - A page holds 5,000 to 10,000 events and names the next one (`continuationToken`) until the
//!   last; a page can be empty and still not be the last.
//! - `$filter` takes `Activity` and `UserId` with `eq` and `and` only, so views of reports
//!   (`ViewReport`) and of dashboards (`ViewDashboard`) are read one after the other.
//!
//! The hours read are a range kept on the BI tool. Each read adds the hours since, oldest first,
//! then goes back an hour at a time until the 28 days are read: the first read shows the last few
//! days, and the rest fills in over the hours after. An hour counts once both activities are read
//! in full; one cut short by the budget or an error is read again next time.

use crate::data_observability::bi::request_error::BiRequestError;
use crate::data_observability::bi::usage::{BiUsageRange, BiUsageRead, BiViewTally};
use crate::data_observability::bi_refresh::DATA_DASHBOARD_USAGE_WINDOW_DAYS;
use crate::data_observability::js::{clamp_utf16, date_parse, js_trim};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_sandbox::js::value::number_to_js_string;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// The requests one read may send (`POWER_BI_ACTIVITY_REQUEST_BUDGET`): half of what Power BI
/// allows an hour.
pub const POWER_BI_ACTIVITY_REQUEST_BUDGET: usize = 100;

/// How long an event can take to appear in the activity log.
const ACTIVITY_DELAY_IN_MS: i64 = 60 * 60 * 1000;
const HOUR_IN_MS: i64 = 60 * 60 * 1000;
const DAY_IN_MS: i64 = 24 * HOUR_IN_MS;
/// Room between the oldest hour asked for and the 28 days Power BI reads back.
const OLDEST_HOUR_SLACK_IN_MS: i64 = 5 * 60 * 1000;
/// Pages of one hour of one activity, at most: a page holds thousands of events.
const MAX_PAGES_PER_HOUR: usize = 50;
const MAX_ID_LENGTH: usize = 100;
const MAX_VIEWER_LENGTH: usize = 320;
const MAX_TOKEN_LENGTH: usize = 10_000;

/// `encodeURIComponent`'s set: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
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

/// The hours of Power BI's activity log read already (`PowerBiUsageCursor`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiUsageCursor {
    /// Earliest hour read so far.
    pub from: Option<DateTime<Utc>>,
    /// End of the newest hour read so far.
    pub until: Option<DateTime<Utc>>,
}

/// The activities counted as views (`PowerBiViewActivity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerBiViewActivity {
    /// A report opened.
    ViewReport,
    /// A dashboard opened.
    ViewDashboard,
}

impl PowerBiViewActivity {
    /// Power BI's name for the activity.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ViewReport => "ViewReport",
            Self::ViewDashboard => "ViewDashboard",
        }
    }

    fn item_id_fields(self) -> &'static [&'static str] {
        match self {
            // A report viewed in an app names the app's copy, and the report it copies.
            Self::ViewReport => &["AppReportId", "ReportId", "ArtifactId"],
            Self::ViewDashboard => &["DashboardId", "ArtifactId"],
        }
    }
}

const VIEW_ACTIVITIES: [PowerBiViewActivity; 2] = [
    PowerBiViewActivity::ViewReport,
    PowerBiViewActivity::ViewDashboard,
];

/// One page of activity events (`PowerBiActivityPage`).
#[derive(Debug, Clone, PartialEq)]
pub struct PowerBiActivityPage {
    /// The events on the page.
    pub events: Vec<Map<String, Value>>,
    /// The next page's token; none on the last page.
    pub continuation_token: Option<String>,
}

/// One view of a listed report or dashboard (`PowerBiView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerBiView {
    /// The report's or dashboard's id as listed.
    pub external_id: String,
    /// Who opened it, in lower case; empty when Power BI names nobody.
    pub viewer: String,
    /// When they opened it.
    pub at: DateTime<Utc>,
}

/// What GETs a path of Power BI's REST API, answering its JSON.
#[async_trait]
pub trait PowerBiGetter: Send + Sync {
    /// GET `path` under Power BI's API root.
    async fn get(&self, path: &str) -> Result<Value, BiRequestError>;
}

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number_to_js_string(number.as_f64().unwrap_or(f64::NAN)),
        _ => return String::new(),
    };
    clamp_utf16(js_trim(&text), max_length).into_owned()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn iso_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(iso)
        .unwrap_or_default()
}

fn encode_uri_component(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

/// Strict `decodeURIComponent`: fails on any malformed `%` sequence or invalid UTF-8.
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = (*bytes.get(i + 1)? as char).to_digit(16)?;
            let lo = (*bytes.get(i + 2)? as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// One page of activity events (`readPowerBiActivityPage`): its events, and the token of the next
/// page while there is one.
pub fn read_power_bi_activity_page(body: &Value) -> PowerBiActivityPage {
    let Some(page) = body.as_object() else {
        return PowerBiActivityPage {
            events: Vec::new(),
            continuation_token: None,
        };
    };
    let events = page
        .get("activityEventEntities")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_object().filter(|obj| !obj.is_empty()).cloned())
                .collect()
        })
        .unwrap_or_default();
    let token = read_text(page.get("continuationToken"), MAX_TOKEN_LENGTH);
    let is_last = page.get("lastResultSet") == Some(&Value::Bool(true));
    PowerBiActivityPage {
        events,
        continuation_token: (!is_last && !token.is_empty()).then_some(token),
    }
}

/// A view of a listed report or dashboard, from an event (`readPowerBiView`): whose, of what, and
/// when. An event of any other activity, of an item not listed, or that says the view failed, is
/// no view.
pub fn read_power_bi_view(
    event: &Map<String, Value>,
    items: &HashMap<String, String>,
) -> Option<PowerBiView> {
    let activity_text = read_text(event.get("Activity"), 100).to_lowercase();
    let activity = VIEW_ACTIVITIES
        .iter()
        .copied()
        .find(|candidate| candidate.as_str().to_lowercase() == activity_text)?;
    if event.get("IsSuccess") == Some(&Value::Bool(false)) {
        return None;
    }
    let at_ms = date_parse(&read_text(event.get("CreationTime"), 100))?;
    let at = DateTime::<Utc>::from_timestamp_millis(at_ms)?;
    for field in activity.item_id_fields() {
        let key = read_text(event.get(*field), MAX_ID_LENGTH).to_lowercase();
        if let Some(external_id) = items.get(&key) {
            let user_id = read_text(event.get("UserId"), MAX_VIEWER_LENGTH);
            let viewer = if !user_id.is_empty() {
                user_id
            } else {
                read_text(event.get("UserKey"), MAX_VIEWER_LENGTH)
            }
            .to_lowercase();
            return Some(PowerBiView {
                external_id: external_id.clone(),
                viewer,
                at,
            });
        }
    }
    None
}

fn floor_to_hour(at_ms: i64) -> i64 {
    at_ms.div_euclid(HOUR_IN_MS) * HOUR_IN_MS
}

fn ceil_to_hour(at_ms: i64) -> i64 {
    let floored = floor_to_hour(at_ms);
    if floored == at_ms {
        floored
    } else {
        floored + HOUR_IN_MS
    }
}

/// Views counted by item, viewer and hour (`tallyPowerBiViews`), in the order met.
pub fn tally_power_bi_views(views: &[PowerBiView]) -> Vec<BiViewTally> {
    let mut tallies: Vec<BiViewTally> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for view in views {
        let hour = iso_ms(floor_to_hour(view.at.timestamp_millis()));
        let key = format!("{}\u{0}{}\u{0}{hour}", view.external_id, view.viewer);
        let view_iso = iso(view.at);
        if let Some(&idx) = by_key.get(&key) {
            if let Some(tally) = tallies.get_mut(idx) {
                tally.views += 1;
                if view_iso > tally.last_viewed_at {
                    tally.last_viewed_at = view_iso;
                }
            }
        } else {
            let idx = tallies.len();
            by_key.insert(key, idx);
            tallies.push(BiViewTally {
                external_id: view.external_id.clone(),
                viewer: view.viewer.clone(),
                hour,
                views: 1,
                last_viewed_at: view_iso,
            });
        }
    }
    tallies
}

/// A token as Power BI gives it is already URL-encoded, and one may not be: either way it is sent
/// encoded once (`encodeContinuationToken`).
pub fn encode_continuation_token(token: &str) -> String {
    let raw = decode_uri_component(token).unwrap_or_else(|| token.to_string());
    encode_uri_component(&raw)
}

/// The first page of one hour of one activity (`getPowerBiActivityPath`).
pub fn get_power_bi_activity_path(
    hour_start: DateTime<Utc>,
    activity: PowerBiViewActivity,
) -> String {
    let start = iso(hour_start);
    // The hour's last instant: a request's two times are in the same UTC day.
    let end = iso_ms(hour_start.timestamp_millis() + HOUR_IN_MS - 1);
    format!(
        "/admin/activityevents?startDateTime='{start}'&endDateTime='{end}'&$filter={}",
        encode_uri_component(&format!("Activity eq '{}'", activity.as_str()))
    )
}

/// The page after, as Power BI's own `continuationUri` asks for it (`getPowerBiContinuationPath`).
pub fn get_power_bi_continuation_path(token: &str, activity: PowerBiViewActivity) -> String {
    format!(
        "/admin/activityevents?continuationToken='{}'&$filter={}",
        encode_continuation_token(token),
        encode_uri_component(&format!("Activity eq '{}'", activity.as_str()))
    )
}

/// What stopped reading an hour.
enum HourStop {
    BudgetSpent,
    Request(BiRequestError),
    TooManyPages,
}

/// What reading the activity log gave back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerBiUsageRead {
    /// The hours read and their tallies.
    pub usage: BiUsageRead,
    /// Why not every hour could be read; none when everything within the budget was read.
    pub warning: Option<String>,
}

async fn read_hour(
    getter: &dyn PowerBiGetter,
    hour_start_ms: i64,
    items: &HashMap<String, String>,
    requests: &mut usize,
    budget: usize,
) -> Result<Vec<BiViewTally>, HourStop> {
    let hour_start = DateTime::<Utc>::from_timestamp_millis(hour_start_ms).unwrap_or_else(Utc::now);
    let mut views = Vec::new();
    for activity in VIEW_ACTIVITIES {
        let mut path = get_power_bi_activity_path(hour_start, activity);
        for page in 0.. {
            if *requests >= budget {
                return Err(HourStop::BudgetSpent);
            }
            if page >= MAX_PAGES_PER_HOUR {
                return Err(HourStop::TooManyPages);
            }
            *requests += 1;
            let body = getter.get(&path).await.map_err(HourStop::Request)?;
            let read = read_power_bi_activity_page(&body);
            for event in &read.events {
                if let Some(view) = read_power_bi_view(event, items) {
                    views.push(view);
                }
            }
            match read.continuation_token {
                None => break,
                Some(token) => path = get_power_bi_continuation_path(&token, activity),
            }
        }
    }
    Ok(tally_power_bi_views(&views))
}

/// Reads Power BI's activity log an hour at a time within `request_budget` (`readPowerBiUsage`).
pub async fn read_power_bi_usage(
    getter: &dyn PowerBiGetter,
    cursor: &PowerBiUsageCursor,
    now: DateTime<Utc>,
    items: &HashMap<String, String>,
    request_budget: Option<usize>,
) -> PowerBiUsageRead {
    let budget = request_budget.unwrap_or(POWER_BI_ACTIVITY_REQUEST_BUDGET);
    let now_ms = now.timestamp_millis();
    // The newest hour read has ended an hour ago; the oldest is in Power BI's 28 days.
    let end = floor_to_hour(now_ms - ACTIVITY_DELAY_IN_MS);
    let oldest = ceil_to_hour(
        now_ms - DATA_DASHBOARD_USAGE_WINDOW_DAYS * DAY_IN_MS + OLDEST_HOUR_SLACK_IN_MS,
    );
    let (mut from, mut until) = match (cursor.from, cursor.until) {
        (Some(f), Some(u)) => {
            let f_ms = f.timestamp_millis();
            let u_ms = u.timestamp_millis();
            if f_ms > u_ms
                || u_ms > end
                || u_ms < oldest
                || f_ms.rem_euclid(HOUR_IN_MS) != 0
                || u_ms.rem_euclid(HOUR_IN_MS) != 0
            {
                (end, end)
            } else {
                (f_ms, u_ms)
            }
        }
        _ => (end, end),
    };
    let previous = BiUsageRange {
        from: iso_ms(from),
        until: iso_ms(until),
    };
    let mut tallies: Vec<BiViewTally> = Vec::new();
    let mut requests: usize = 0;
    let mut warning: Option<String> = None;

    let mut stop: Option<HourStop> = None;
    // The hours since the last read, oldest first.
    let mut hour = until;
    while hour < end {
        match read_hour(getter, hour, items, &mut requests, budget).await {
            Ok(hour_tallies) => {
                tallies.extend(hour_tallies);
                until = hour + HOUR_IN_MS;
                hour += HOUR_IN_MS;
            }
            Err(why) => {
                stop = Some(why);
                break;
            }
        }
    }
    // Then back through the 28 days, newest first.
    if stop.is_none() {
        let mut back = from - HOUR_IN_MS;
        while back >= oldest {
            match read_hour(getter, back, items, &mut requests, budget).await {
                Ok(hour_tallies) => {
                    tallies.extend(hour_tallies);
                    from = back;
                    back -= HOUR_IN_MS;
                }
                Err(why) => {
                    stop = Some(why);
                    break;
                }
            }
        }
    }

    if let Some(why) = stop {
        warning = match why {
            // A spent budget is no failure: the next read goes on from here.
            HourStop::BudgetSpent => None,
            HourStop::TooManyPages => Some(format!(
                "Views were not all read: Power BI's activity log did not end after {MAX_PAGES_PER_HOUR} pages of one hour."
            )),
            HourStop::Request(error) if error.is_too_many_requests() => Some(
                "Views were not all read: Power BI allows 200 requests of its activity log an hour, and the rest is read next hour.".to_string(),
            ),
            HourStop::Request(error) => Some(format!("Views were not all read: {}", error.message)),
        };
    }

    PowerBiUsageRead {
        usage: BiUsageRead {
            previous,
            range: BiUsageRange {
                from: iso_ms(from),
                until: iso_ms(until),
            },
            tallies,
        },
        warning,
    }
}
