//! What a question about a RUM application's events names: an event, a field, the filters of a
//! segment, how long a funnel may take, the period of a retention table. The read routes and the
//! saved views read these by the same rules (Node's `ProductAnalyticsEventReads.ts`), so that a
//! view that can be saved is one that can be read.

use crate::js;
use crate::rum_pages;
use serde_json::Value;

/// How many steps a funnel has.
pub const FUNNEL_STEPS: std::ops::RangeInclusive<usize> = 2..=6;
/// The most filters of a segment (`PRODUCT_ANALYTICS_MAX_SEGMENT_FILTERS`).
pub const MAX_SEGMENT_FILTERS: usize = 5;

/// How long after a funnel's first step a person has to finish it, in milliseconds: an hour, a
/// day (the default), a week, two weeks, 30 days.
const FUNNEL_WINDOWS_MS: [i64; 5] = [
    3_600_000,
    86_400_000,
    604_800_000,
    1_209_600_000,
    2_592_000_000,
];
const DEFAULT_FUNNEL_WINDOW_MS: i64 = 86_400_000;
const RETENTION_PERIODS: [&str; 3] = ["day", "week", "month"];
const DEFAULT_RETENTION_PERIOD: &str = "week";
const MAX_FILTER_KEY_LENGTH: usize = 40;
const MAX_FILTER_VALUE_LENGTH: usize = 200;

/// An event to count: a kind and, but for a session's start, a name (`ProductAnalyticsEventRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRef {
    /// `session`, `page` or `custom`.
    pub kind: &'static str,
    /// A page's path or the name the application gave its event; empty for a session's start.
    pub name: String,
}

impl EventRef {
    /// The event `value` names; `None` when it names none (`toProductAnalyticsEventRef`).
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let record = value?.as_object()?;
        let name = || {
            record
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let (kind, name) = match record.get("kind")?.as_str()? {
            "session" => ("session", String::new()),
            "page" => {
                let page = rum_pages::page(name());
                ("page", (!page.is_empty()).then_some(page)?)
            }
            "custom" => ("custom", rum_pages::event_name(name())?),
            _ => return None,
        };
        Some(Self { kind, name })
    }
}

/// What events are broken down and filtered by (`ProductAnalyticsFieldRef`): what the session ran
/// on and where it was, and one property of the event or of its user, named by its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventField {
    DeviceType,
    Browser,
    OperatingSystem,
    Country,
    AppVersion,
    Page,
    Property(String),
    UserProperty(String),
}

impl EventField {
    /// The field `value` names; `None` for an unknown one and for a property without its key
    /// (`toProductAnalyticsFieldRef`).
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let record = value?.as_object()?;
        let key = || {
            let key = js::slice(
                js::trim(record.get("key")?.as_str()?),
                MAX_FILTER_KEY_LENGTH,
            );
            (!key.is_empty()).then(|| key.to_string())
        };
        Some(match record.get("field")?.as_str()? {
            "deviceType" => Self::DeviceType,
            "browser" => Self::Browser,
            "operatingSystem" => Self::OperatingSystem,
            "country" => Self::Country,
            "appVersion" => Self::AppVersion,
            "page" => Self::Page,
            "property" => Self::Property(key()?),
            "userProperty" => Self::UserProperty(key()?),
            _ => return None,
        })
    }

    /// The field as a question spells it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::DeviceType => "deviceType",
            Self::Browser => "browser",
            Self::OperatingSystem => "operatingSystem",
            Self::Country => "country",
            Self::AppVersion => "appVersion",
            Self::Page => "page",
            Self::Property(_) => "property",
            Self::UserProperty(_) => "userProperty",
        }
    }

    /// The property's key; empty for the other fields.
    pub fn key(&self) -> &str {
        match self {
            Self::Property(key) | Self::UserProperty(key) => key,
            _ => "",
        }
    }
}

/// A filter of a segment: events whose field equals a value (`ProductAnalyticsSegmentFilter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentFilter {
    /// What it filters by.
    pub field: EventField,
    /// The value, as it is written; a page in the one spelling the events keep.
    pub value: String,
}

impl SegmentFilter {
    /// The filter `value` writes; `None` without a field or a value
    /// (`toProductAnalyticsSegmentFilter`).
    pub fn read(value: &Value) -> Option<Self> {
        let field = EventField::read(Some(value))?;
        let kept = js::slice(value.get("value")?.as_str()?, MAX_FILTER_VALUE_LENGTH);
        let value = if field == EventField::Page {
            js::slice(&rum_pages::page(kept), MAX_FILTER_VALUE_LENGTH).to_string()
        } else {
            kept.to_string()
        };
        Some(Self { field, value })
    }
}

/// How long a person has to finish a funnel, in milliseconds: a day when `value` names nothing,
/// `None` for a time the page does not offer.
pub fn funnel_window(value: Option<&Value>) -> Option<i64> {
    match value.filter(|window| !window.is_null()) {
        None => Some(DEFAULT_FUNNEL_WINDOW_MS),
        Some(window) => FUNNEL_WINDOWS_MS
            .into_iter()
            .find(|offered| window.as_f64() == Some(*offered as f64)),
    }
}

/// The period a retention table counts in: a week when `value` names nothing, `None` for one the
/// page does not offer.
pub fn retention_period(value: Option<&Value>) -> Option<&'static str> {
    match value.filter(|period| !period.is_null()) {
        None => Some(DEFAULT_RETENTION_PERIOD),
        Some(period) => RETENTION_PERIODS
            .into_iter()
            .find(|offered| period.as_str() == Some(*offered)),
    }
}
