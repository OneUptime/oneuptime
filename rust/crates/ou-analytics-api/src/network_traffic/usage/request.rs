//! A request of a Traffic page's Meraki side (`NetworkTrafficUsage.ts` and
//! `NetworkTrafficUsageSummary.parseRequest` / `parseListRequest`): its device or site, window
//! and filters, and a whole list's own parts. Anything that is not one is refused with a reason,
//! never ignored: ignoring it would widen what the page shows without saying so.

use super::super::request::PageRequest;
use crate::AnalyticsApiError;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// The longest network ID, serial or uplink name a filter takes.
const MAX_FILTER_VALUE_LENGTH: usize = 64;
/// Rows a page of a list holds unless asked otherwise, and at most.
pub(super) const LIST_PAGE_SIZE: u64 = 25;
pub(super) const MAX_LIST_PAGE_SIZE: u64 = 100;
/// How far in a list may be paged: past this, search instead.
pub(super) const MAX_LIST_SKIP: u64 = 100_000;
/// The longest text a list is searched for.
const MAX_SEARCH_LENGTH: usize = 100;

fn bad_data(message: impl Into<String>) -> AnalyticsApiError {
    AnalyticsApiError::BadData(message.into())
}

fn is_control(character: char) -> bool {
    matches!(character, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}')
}

/// The kinds of traffic a controller reports (`NetworkTrafficUsageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UsageKind {
    Uplink,
    Application,
    Client,
    UplinkHealth,
}

impl UsageKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Uplink => "uplink",
            Self::Application => "application",
            Self::Client => "client",
            Self::UplinkHealth => "uplinkHealth",
        }
    }

    /// An appliance's uplinks and their health, which a serial or an uplink filter holds.
    pub(super) fn is_uplink(self) -> bool {
        matches!(self, Self::Uplink | Self::UplinkHealth)
    }
}

/// The whole lists a page opens (`NetworkTrafficUsageListKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListKind {
    Networks,
    Applications,
    Clients,
}

impl ListKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Networks => "networks",
            Self::Applications => "applications",
            Self::Clients => "clients",
        }
    }
}

/// How a list is sorted, busiest first (`NetworkTrafficUsageListSort`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListSort {
    Total,
    In,
    Out,
}

/// What a page is narrowed to (`NetworkTrafficUsageFilters`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct UsageFilters {
    /// One of the controller's networks ("L_123...").
    pub(super) controller_network_id: Option<String>,
    /// One appliance, by its serial, in upper case.
    pub(super) device_serial: Option<String>,
    /// One uplink, by its name ("wan1").
    pub(super) interface_name: Option<String>,
}

/// Letters, digits, "_" and "-": every Meraki network ID and serial is these.
fn is_identifier_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_FILTER_VALUE_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// An uplink's name is whatever the controller calls it: any one line of text.
fn is_uplink_name_text(text: &str) -> bool {
    !text.is_empty()
        && text.encode_utf16().count() <= MAX_FILTER_VALUE_LENGTH
        && !text.chars().any(is_control)
}

impl UsageFilters {
    /// The filters a request carries, checked (`NetworkTrafficUsageFiltersUtil.sanitize`).
    pub(super) fn sanitize(value: Option<&Value>) -> Result<Self, AnalyticsApiError> {
        let raw = match value {
            None | Some(Value::Null) => return Ok(Self::default()),
            Some(Value::Object(raw)) => raw,
            Some(_) => return Err(bad_data("filters must be an object")),
        };
        let given = |field: &str| -> Option<&Value> {
            raw.get(field)
                .filter(|value| !value.is_null() && value.as_str() != Some(""))
        };
        let mut filters = Self::default();
        if let Some(network_id) = given("controllerNetworkId") {
            match network_id.as_str().filter(|id| is_identifier_text(id)) {
                Some(id) => filters.controller_network_id = Some(id.to_string()),
                None => return Err(bad_data("controllerNetworkId is not a network ID")),
            }
        }
        if let Some(serial) = given("deviceSerial") {
            match serial.as_str().filter(|serial| is_identifier_text(serial)) {
                Some(serial) => filters.device_serial = Some(serial.to_uppercase()),
                None => return Err(bad_data("deviceSerial is not a serial number")),
            }
        }
        if let Some(name) = given("interfaceName") {
            match name.as_str().filter(|name| is_uplink_name_text(name)) {
                Some(name) => filters.interface_name = Some(name.to_string()),
                None => return Err(bad_data("interfaceName is not an uplink's name")),
            }
        }
        Ok(filters)
    }

    /// The same, but for an uplink's filter: what the page compares its uplinks by.
    pub(super) fn without_uplink(&self) -> Self {
        Self {
            interface_name: None,
            ..self.clone()
        }
    }
}

/// A page's request: its device or site, its window, and its filters.
#[derive(Debug, Clone)]
pub(super) struct UsageRequest {
    pub(super) page: PageRequest,
    pub(super) filters: UsageFilters,
}

impl UsageRequest {
    pub(super) fn parse(
        body: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Self, AnalyticsApiError> {
        Ok(Self {
            page: PageRequest::parse_window(body, now)?,
            filters: UsageFilters::sanitize(body.get("filters"))?,
        })
    }

    /// Whether this is the whole network's page.
    pub(super) fn is_page_of_all(&self) -> bool {
        self.page.network_device_id.is_none() && self.page.network_site_id.is_none()
    }
}

/// One page of a whole list (`NetworkTrafficUsageListRequest`).
#[derive(Debug, Clone)]
pub(super) struct ListRequest {
    pub(super) usage: UsageRequest,
    pub(super) list: ListKind,
    /// What Top networks is of on the page the list opened from.
    pub(super) primary_kind: UsageKind,
    pub(super) search: String,
    pub(super) sort_by: ListSort,
    pub(super) skip: u64,
    pub(super) limit: u64,
}

impl ListRequest {
    pub(super) fn parse(
        body: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Self, AnalyticsApiError> {
        Ok(Self {
            usage: UsageRequest::parse(body, now)?,
            list: read_list(body.get("list"))?,
            primary_kind: read_primary_kind(body.get("primaryKind"))?,
            search: read_search(body.get("search"))?,
            sort_by: read_sort(body.get("sortBy"))?,
            skip: read_whole(body.get("skip"), "skip", 0, 0, MAX_LIST_SKIP)?,
            limit: read_whole(
                body.get("limit"),
                "limit",
                LIST_PAGE_SIZE,
                1,
                MAX_LIST_PAGE_SIZE,
            )?,
        })
    }
}

/// `None`, `null` and `""`: a value not given.
fn is_unset(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str) == Some("")
}

fn read_list(value: Option<&Value>) -> Result<ListKind, AnalyticsApiError> {
    match value.and_then(Value::as_str) {
        Some("networks") => Ok(ListKind::Networks),
        Some("applications") => Ok(ListKind::Applications),
        Some("clients") => Ok(ListKind::Clients),
        _ => Err(bad_data(
            "list must be one of networks, applications, clients",
        )),
    }
}

fn read_sort(value: Option<&Value>) -> Result<ListSort, AnalyticsApiError> {
    if is_unset(value) {
        return Ok(ListSort::Total);
    }
    match value.and_then(Value::as_str) {
        Some("total") => Ok(ListSort::Total),
        Some("in") => Ok(ListSort::In),
        Some("out") => Ok(ListSort::Out),
        _ => Err(bad_data("sortBy must be one of total, in, out")),
    }
}

fn read_primary_kind(value: Option<&Value>) -> Result<UsageKind, AnalyticsApiError> {
    if is_unset(value) {
        return Ok(UsageKind::Uplink);
    }
    match value.and_then(Value::as_str) {
        Some("uplink") => Ok(UsageKind::Uplink),
        Some("application") => Ok(UsageKind::Application),
        _ => Err(bad_data("primaryKind must be uplink or application")),
    }
}

/// The search as the database is asked for it: one line, its control characters dropped,
/// cut at 100 characters, trimmed.
fn read_search(value: Option<&Value>) -> Result<String, AnalyticsApiError> {
    let text = match value {
        None | Some(Value::Null) => return Ok(String::new()),
        Some(Value::String(text)) => text,
        Some(_) => return Err(bad_data("search must be text")),
    };
    let search: String = text
        .chars()
        .filter(|character| !is_control(*character))
        .take(MAX_SEARCH_LENGTH)
        .collect();
    Ok(search.trim().to_string())
}

/// A whole number from `min` to `max`, or `fallback` when none is given. JSON's `5.0` is a
/// whole number, as it is to JavaScript.
fn read_whole(
    value: Option<&Value>,
    field: &str,
    fallback: u64,
    min: u64,
    max: u64,
) -> Result<u64, AnalyticsApiError> {
    if is_unset(value) {
        return Ok(fallback);
    }
    let whole = value
        .and_then(Value::as_f64)
        .filter(|number| number.fract() == 0.0 && *number >= min as f64 && *number <= max as f64)
        .map(|number| number as u64);
    whole.ok_or_else(|| {
        bad_data(format!(
            "{field} must be a whole number from {min} to {max}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refusal(result: Result<impl std::fmt::Debug, AnalyticsApiError>) -> String {
        match result {
            Err(AnalyticsApiError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn filters_are_checked_never_ignored() {
        let filters = UsageFilters::sanitize(Some(&json!({
            "controllerNetworkId": "L_6463",
            "deviceSerial": "q2xx-aaaa-0001",
            "interfaceName": "wan 1",
        })));
        assert_eq!(
            filters.ok(),
            Some(UsageFilters {
                controller_network_id: Some("L_6463".into()),
                device_serial: Some("Q2XX-AAAA-0001".into()),
                interface_name: Some("wan 1".into()),
            })
        );
        let empty = UsageFilters::sanitize(Some(
            &json!({ "controllerNetworkId": "", "deviceSerial": null }),
        ));
        assert_eq!(empty.ok(), Some(UsageFilters::default()));
        assert_eq!(
            refusal(UsageFilters::sanitize(Some(&json!([])))),
            "filters must be an object"
        );
        assert_eq!(
            refusal(UsageFilters::sanitize(Some(
                &json!({ "controllerNetworkId": 42 })
            ))),
            "controllerNetworkId is not a network ID"
        );
        assert_eq!(
            refusal(UsageFilters::sanitize(Some(
                &json!({ "deviceSerial": "Q2XX' OR 1=1" })
            ))),
            "deviceSerial is not a serial number"
        );
        assert_eq!(
            refusal(UsageFilters::sanitize(Some(
                &json!({ "interfaceName": "wan1\nwan2" })
            ))),
            "interfaceName is not an uplink's name"
        );
        assert_eq!(
            refusal(UsageFilters::sanitize(Some(
                &json!({ "controllerNetworkId": "L".repeat(65) })
            ))),
            "controllerNetworkId is not a network ID"
        );
    }

    #[test]
    fn a_list_request_and_its_page() {
        let now = Utc::now();
        let request = ListRequest::parse(
            &body(json!({
                "list": "clients",
                "primaryKind": "application",
                "search": "  ipad\u{0007} of   ",
                "sortBy": "in",
                "skip": 50.0,
                "limit": 10,
            })),
            now,
        );
        let request = request.ok();
        assert_eq!(request.as_ref().map(|r| r.list), Some(ListKind::Clients));
        assert_eq!(
            request.as_ref().map(|r| r.primary_kind),
            Some(UsageKind::Application)
        );
        assert_eq!(request.as_ref().map(|r| r.search.as_str()), Some("ipad of"));
        assert_eq!(request.as_ref().map(|r| r.sort_by), Some(ListSort::In));
        assert_eq!(request.as_ref().map(|r| (r.skip, r.limit)), Some((50, 10)));

        let defaults = ListRequest::parse(&body(json!({ "list": "networks" })), now).ok();
        assert_eq!(defaults.as_ref().map(|r| (r.skip, r.limit)), Some((0, 25)));
        assert_eq!(defaults.as_ref().map(|r| r.sort_by), Some(ListSort::Total));
        assert_eq!(
            defaults.as_ref().map(|r| r.primary_kind),
            Some(UsageKind::Uplink)
        );

        let refused = |value: Value| refusal(ListRequest::parse(&body(value), now));
        assert_eq!(
            refused(json!({})),
            "list must be one of networks, applications, clients"
        );
        assert_eq!(
            refused(json!({ "list": "devices" })),
            "list must be one of networks, applications, clients"
        );
        assert_eq!(
            refused(json!({ "list": "networks", "sortBy": "name" })),
            "sortBy must be one of total, in, out"
        );
        assert_eq!(
            refused(json!({ "list": "networks", "primaryKind": "client" })),
            "primaryKind must be uplink or application"
        );
        assert_eq!(
            refused(json!({ "list": "networks", "search": 7 })),
            "search must be text"
        );
        assert_eq!(
            refused(json!({ "list": "networks", "skip": 100_001 })),
            "skip must be a whole number from 0 to 100000"
        );
        assert_eq!(
            refused(json!({ "list": "networks", "limit": 0.5 })),
            "limit must be a whole number from 1 to 100"
        );
        assert_eq!(
            refused(json!({ "list": "networks", "limit": "10" })),
            "limit must be a whole number from 1 to 100"
        );
        let long = ListRequest::parse(
            &body(json!({ "list": "networks", "search": "x".repeat(300) })),
            now,
        )
        .ok();
        assert_eq!(long.map(|r| r.search.len()), Some(100));
    }
}
