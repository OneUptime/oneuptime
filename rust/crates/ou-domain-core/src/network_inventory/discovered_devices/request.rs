//! What the Discovered Devices list is asked for (`readDiscoveredDeviceListRequest`): what a
//! request leaves out has a default, and what is there and wrong is refused.

use crate::DomainError;
use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use ou_model_hooks::line_items::read_date;
use serde_json::{Map, Value};
use std::ops::RangeInclusive;
use uuid::Uuid;

/// Devices a page has when a request does not say (`DEFAULT_DISCOVERED_DEVICE_PAGE_SIZE`).
const DEFAULT_PAGE_SIZE: i64 = 25;
/// The most devices one page has (`MAX_DISCOVERED_DEVICE_PAGE_SIZE`).
const MAX_PAGE_SIZE: i64 = 100;
/// The longest search, and the longest value of a filter (`MAX_DISCOVERED_DEVICE_SEARCH_LENGTH`).
const MAX_SEARCH_LENGTH: usize = 100;
/// The most filters one request has (`MAX_DISCOVERED_DEVICE_FILTERS`).
const MAX_FILTERS: usize = 20;
/// The most values one filter has (`MAX_DISCOVERED_DEVICE_FILTER_VALUES`).
const MAX_FILTER_VALUES: usize = 100;
/// The largest whole number a request can name (`Number.MAX_SAFE_INTEGER`).
const MAX_WHOLE_NUMBER: i64 = 9_007_199_254_740_991;

const FILTER_REFUSED: &str = "One of the filters cannot be used. Clear it and pick it again.";
const SITE_NOT_FOUND: &str = "This site was not found.";

/// Which of the devices are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Show {
    NotMonitored,
    Monitored,
    Hidden,
    All,
}

/// What the list is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    LastSeen,
    FirstSeen,
    Name,
    IpAddress,
    Vendor,
}

/// A text of a device a filter compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextField {
    /// The name the list shows.
    Name,
    IpAddress,
    MacAddress,
    Vendor,
    Hostname,
}

/// How a filter compares a text, whatever its case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextIs {
    Equal,
    NotEqual,
    Containing,
    NotContaining,
    StartingWith,
    EndingWith,
    Empty,
    NotEmpty,
}

/// One of the filters over the list. Every one must hold.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Filter {
    Text(TextField, TextIs, String),
    /// At one of these sites.
    AtSites(Vec<Uuid>),
    /// At none of these sites, or at no site at all.
    NotAtSites(Vec<Uuid>),
    /// Whether it is at a site.
    HasSite(bool),
    /// Whether a network controller saw it, and not a switch or a router that is walked.
    FromController(bool),
    SeenBefore(DateTime<Utc>),
    SeenAfter(DateTime<Utc>),
    SeenBetween(DateTime<Utc>, DateTime<Utc>),
}

/// A page of the list (`DiscoveredDeviceListRequest`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ListRequest {
    pub(super) search: String,
    pub(super) filters: Vec<Filter>,
    pub(super) show: Show,
    /// One site's devices only.
    pub(super) site: Option<Uuid>,
    pub(super) sort: Sort,
    pub(super) is_descending: bool,
    pub(super) limit: i64,
    pub(super) skip: i64,
}

fn bad(message: impl Into<String>) -> DomainError {
    DomainError::BadData(message.into())
}

/// What a request says at `key`, unless that is nothing.
fn said<'a>(asked: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    asked
        .get(key)
        .filter(|value| !value.is_null() && value.as_str() != Some(""))
}

/// The one of `choices` a request names at `key`; `None` where it names nothing.
fn choice<T: Copy>(
    asked: &Map<String, Value>,
    key: &str,
    choices: &[(&str, T)],
    refusal: &str,
) -> Result<Option<T>, DomainError> {
    let Some(value) = said(asked, key) else {
        return Ok(None);
    };
    let named = choices
        .iter()
        .find(|(name, _)| value.as_str() == Some(*name));
    named
        .map(|(_, choice)| Some(*choice))
        .ok_or_else(|| bad(refusal))
}

/// The whole number a request names at `key`, as a number or as text.
fn whole_number(
    asked: &Map<String, Value>,
    key: &str,
    fallback: i64,
    allowed: RangeInclusive<i64>,
    refusal: &str,
) -> Result<i64, DomainError> {
    let Some(value) = said(asked, key) else {
        return Ok(fallback);
    };
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => Some(js::string_to_number(text)),
        _ => None,
    };
    number
        .filter(|number| number.fract() == 0.0 && number.abs() <= MAX_WHOLE_NUMBER as f64)
        .map(|number| number as i64)
        .filter(|number| allowed.contains(number))
        .ok_or_else(|| bad(refusal))
}

/// The id of a site.
fn site_id(text: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(js::trim(text)).map_err(|_| bad(SITE_NOT_FOUND))
}

impl ListRequest {
    pub(super) fn read(asked: &Map<String, Value>) -> Result<Self, DomainError> {
        let search = match asked.get("search") {
            None | Some(Value::Null) => "",
            Some(Value::String(text)) => js::trim(text),
            Some(_) => return Err(bad("Search for a name, address, MAC or maker.")),
        };
        if js::length(search) > MAX_SEARCH_LENGTH {
            return Err(bad(format!(
                "Search for at most {MAX_SEARCH_LENGTH} characters."
            )));
        }
        let show = choice(
            asked,
            "show",
            &[
                ("notMonitored", Show::NotMonitored),
                ("monitored", Show::Monitored),
                ("hidden", Show::Hidden),
                ("all", Show::All),
            ],
            "Show the devices that are not monitored, the monitored ones, the hidden ones, or all of them.",
        )?;
        let filters = read_filters(asked.get("filters"))?;
        let site = said(asked, "siteId")
            .map(|id| site_id(id.as_str().unwrap_or_default()))
            .transpose()?;
        let sort = choice(
            asked,
            "sort",
            &[
                ("lastSeen", Sort::LastSeen),
                ("name", Sort::Name),
                ("ipAddress", Sort::IpAddress),
                ("vendor", Sort::Vendor),
                ("firstSeen", Sort::FirstSeen),
            ],
            "Sort by last seen, name, IP address, maker or first seen.",
        )?
        .unwrap_or(Sort::LastSeen);
        let is_descending = choice(
            asked,
            "sortOrder",
            &[("asc", false), ("desc", true)],
            "Sort up or down.",
        )?;
        let refusal = format!("Show between 1 and {MAX_PAGE_SIZE} devices a page.");
        Ok(Self {
            search: search.to_string(),
            filters,
            show: show.unwrap_or(Show::NotMonitored),
            site,
            sort,
            // Without an order, a time reads best from the latest, and a text from its start.
            is_descending: is_descending
                .unwrap_or(matches!(sort, Sort::LastSeen | Sort::FirstSeen)),
            limit: whole_number(
                asked,
                "limit",
                DEFAULT_PAGE_SIZE,
                1..=MAX_PAGE_SIZE,
                &refusal,
            )?,
            skip: whole_number(
                asked,
                "skip",
                0,
                0..=MAX_WHOLE_NUMBER,
                "This page of devices does not exist.",
            )?,
        })
    }
}

/// The filters a request has (`readDiscoveredDeviceFilters`). One with nothing to compare with
/// yet, whose value is still being typed, is left out.
fn read_filters(value: Option<&Value>) -> Result<Vec<Filter>, DomainError> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(bad(FILTER_REFUSED)),
    };
    if items.len() > MAX_FILTERS {
        return Err(bad(format!(
            "Filter by at most {MAX_FILTERS} things at a time."
        )));
    }
    let filters: Result<Vec<Option<Filter>>, DomainError> = items.iter().map(read_filter).collect();
    Ok(filters?.into_iter().flatten().collect())
}

fn read_filter(item: &Value) -> Result<Option<Filter>, DomainError> {
    let word = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
    let (field, operator) = (word("field"), word("operator"));
    let values = filter_values(item.get("values"))?;
    match field {
        "site" => site_filter(operator, &values),
        "source" => source_filter(operator, &values),
        "lastSeen" => last_seen_filter(operator, &values),
        _ => text_filter(field, operator, values),
    }
}

/// A filter's values, trimmed, those that say something.
fn filter_values(value: Option<&Value>) -> Result<Vec<String>, DomainError> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= MAX_FILTER_VALUES => items,
        Some(_) => return Err(bad(FILTER_REFUSED)),
    };
    let mut values = Vec::new();
    for item in items {
        let text = js::trim(item.as_str().ok_or_else(|| bad(FILTER_REFUSED))?);
        if js::length(text) > MAX_SEARCH_LENGTH {
            return Err(bad(format!(
                "Filter for at most {MAX_SEARCH_LENGTH} characters."
            )));
        }
        if !text.is_empty() {
            values.push(text.to_string());
        }
    }
    Ok(values)
}

/// A text is compared with the one value typed.
fn text_filter(
    field: &str,
    operator: &str,
    values: Vec<String>,
) -> Result<Option<Filter>, DomainError> {
    let field = match field {
        "name" => TextField::Name,
        "ipAddress" => TextField::IpAddress,
        "macAddress" => TextField::MacAddress,
        "vendor" => TextField::Vendor,
        "hostname" => TextField::Hostname,
        _ => return Err(bad(FILTER_REFUSED)),
    };
    let is = match operator {
        "is" => TextIs::Equal,
        "is_not" => TextIs::NotEqual,
        "contains" => TextIs::Containing,
        "not_contains" => TextIs::NotContaining,
        "starts_with" => TextIs::StartingWith,
        "ends_with" => TextIs::EndingWith,
        "is_empty" => TextIs::Empty,
        "is_not_empty" => TextIs::NotEmpty,
        _ => return Err(bad(FILTER_REFUSED)),
    };
    if matches!(is, TextIs::Empty | TextIs::NotEmpty) {
        return Ok(Some(Filter::Text(field, is, String::new())));
    }
    let value = values.into_iter().next();
    Ok(value.map(|value| Filter::Text(field, is, value)))
}

fn site_filter(operator: &str, values: &[String]) -> Result<Option<Filter>, DomainError> {
    let is_one_of_them = match operator {
        "is_empty" => return Ok(Some(Filter::HasSite(false))),
        "is_not_empty" => return Ok(Some(Filter::HasSite(true))),
        "is" => true,
        "is_not" => false,
        _ => return Err(bad(FILTER_REFUSED)),
    };
    let sites: Result<Vec<Uuid>, DomainError> = values.iter().map(|id| site_id(id)).collect();
    let sites = sites?;
    Ok(match (sites.is_empty(), is_one_of_them) {
        (true, _) => None,
        (false, true) => Some(Filter::AtSites(sites)),
        (false, false) => Some(Filter::NotAtSites(sites)),
    })
}

/// What saw the device: `walk`, `controller`, or both, which leaves none out.
fn source_filter(operator: &str, values: &[String]) -> Result<Option<Filter>, DomainError> {
    let named = |source: &str| values.iter().any(|value| value == source);
    let is_known = |value: &String| ["walk", "controller"].contains(&value.as_str());
    if operator != "is" || !values.iter().all(is_known) {
        return Err(bad(FILTER_REFUSED));
    }
    let (walk, controller) = (named("walk"), named("controller"));
    Ok((walk != controller).then_some(Filter::FromController(controller)))
}

fn last_seen_filter(operator: &str, values: &[String]) -> Result<Option<Filter>, DomainError> {
    let time = |text: &str| {
        read_date(Some(&Value::from(text))).ok_or_else(|| bad("Pick a date to filter by."))
    };
    Ok(match (operator, values) {
        ("before", [at, ..]) => Some(Filter::SeenBefore(time(at)?)),
        ("after", [at, ..]) => Some(Filter::SeenAfter(time(at)?)),
        ("between", [from, to, ..]) => Some(Filter::SeenBetween(time(from)?, time(to)?)),
        ("before" | "after" | "between", _) => None,
        _ => return Err(bad(FILTER_REFUSED)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SITE: &str = "40000000-0000-4000-8000-00000000000A";

    fn read(asked: Value) -> Result<ListRequest, String> {
        let asked = asked.as_object().cloned().unwrap_or_default();
        ListRequest::read(&asked).map_err(|refusal| refusal.to_string())
    }

    fn filters(filters: Value) -> Result<Vec<Filter>, String> {
        read(json!({ "filters": filters })).map(|request| request.filters)
    }

    fn filter(field: &str, operator: &str, values: Value) -> Result<Vec<Filter>, String> {
        filters(json!([{ "field": field, "operator": operator, "values": values }]))
    }

    #[test]
    fn what_a_request_leaves_out_has_a_default() -> Result<(), String> {
        let page = ListRequest {
            search: String::new(),
            filters: Vec::new(),
            show: Show::NotMonitored,
            site: None,
            sort: Sort::LastSeen,
            is_descending: true,
            limit: 25,
            skip: 0,
        };
        assert_eq!(read(json!({}))?, page);
        let nothing = json!({
            "search": null, "filters": null, "show": "", "siteId": "", "sort": null,
            "sortOrder": "", "limit": "", "skip": null,
        });
        assert_eq!(read(nothing)?, page);
        Ok(())
    }

    #[test]
    fn a_page_is_read_as_it_is_asked_for() -> Result<(), String> {
        let asked = json!({
            "search": "  front desk ", "show": "hidden", "siteId": format!(" {SITE} "),
            "sort": "vendor", "sortOrder": "desc", "limit": " 100 ", "skip": 50.0,
        });
        let page = ListRequest {
            search: "front desk".to_string(),
            filters: Vec::new(),
            show: Show::Hidden,
            site: Uuid::parse_str(SITE).ok(),
            sort: Sort::Vendor,
            is_descending: true,
            limit: 100,
            skip: 50,
        };
        assert_eq!(read(asked)?, page);
        for (sort, is_descending) in [
            ("lastSeen", true),
            ("firstSeen", true),
            ("name", false),
            ("ipAddress", false),
            ("vendor", false),
        ] {
            assert_eq!(read(json!({ "sort": sort }))?.is_descending, is_descending);
        }
        Ok(())
    }

    #[test]
    fn what_is_there_and_wrong_is_refused() {
        let long = "x".repeat(101);
        for (asked, refusal) in [
            (
                json!({ "search": 5 }),
                "Search for a name, address, MAC or maker.",
            ),
            (
                json!({ "search": long }),
                "Search for at most 100 characters.",
            ),
            (
                json!({ "show": "some" }),
                "Show the devices that are not monitored, the monitored ones, the hidden ones, or all of them.",
            ),
            (json!({ "siteId": "head office" }), SITE_NOT_FOUND),
            (json!({ "siteId": 4 }), SITE_NOT_FOUND),
            (
                json!({ "sort": "color" }),
                "Sort by last seen, name, IP address, maker or first seen.",
            ),
            (json!({ "sortOrder": "up" }), "Sort up or down."),
            (
                json!({ "limit": 101 }),
                "Show between 1 and 100 devices a page.",
            ),
            (
                json!({ "limit": 2.5 }),
                "Show between 1 and 100 devices a page.",
            ),
            (
                json!({ "limit": [] }),
                "Show between 1 and 100 devices a page.",
            ),
            (
                json!({ "skip": -1 }),
                "This page of devices does not exist.",
            ),
            (
                json!({ "skip": "two" }),
                "This page of devices does not exist.",
            ),
        ] {
            assert_eq!(read(asked), Err(refusal.to_string()));
        }
    }

    #[test]
    fn a_filter_is_a_field_and_how_to_compare_it() -> Result<(), String> {
        let site = Uuid::parse_str(SITE).map_err(|error| error.to_string())?;
        let at = |hour: u32| {
            chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
                .and_then(|day| day.and_hms_opt(hour, 0, 0))
                .map(|time| time.and_utc())
                .ok_or("no such time")
        };
        let text = |field, is, value: &str| Filter::Text(field, is, value.to_string());
        for (field, operator, values, expected) in [
            (
                "name",
                "contains",
                json!([" till ", "printer"]),
                text(TextField::Name, TextIs::Containing, "till"),
            ),
            (
                "macAddress",
                "is_not",
                json!(["AA-BB"]),
                text(TextField::MacAddress, TextIs::NotEqual, "AA-BB"),
            ),
            (
                "vendor",
                "is_empty",
                json!(["unused"]),
                text(TextField::Vendor, TextIs::Empty, ""),
            ),
            ("site", "is", json!([SITE]), Filter::AtSites(vec![site])),
            (
                "site",
                "is_not",
                json!([SITE]),
                Filter::NotAtSites(vec![site]),
            ),
            ("site", "is_not_empty", json!([]), Filter::HasSite(true)),
            (
                "source",
                "is",
                json!(["controller"]),
                Filter::FromController(true),
            ),
            (
                "source",
                "is",
                json!(["walk"]),
                Filter::FromController(false),
            ),
            (
                "lastSeen",
                "before",
                json!(["2026-12-01T09:00:00.000Z"]),
                Filter::SeenBefore(at(9)?),
            ),
            (
                "lastSeen",
                "between",
                json!(["2026-12-01", "2026-12-01T09:00:00.000Z"]),
                Filter::SeenBetween(at(0)?, at(9)?),
            ),
        ] {
            assert_eq!(filter(field, operator, values)?, [expected]);
        }
        Ok(())
    }

    #[test]
    fn a_filter_with_nothing_to_compare_with_yet_is_left_out() {
        for (field, operator, values) in [
            ("name", "is", json!(null)),
            ("hostname", "contains", json!(["  "])),
            ("site", "is", json!([])),
            ("source", "is", json!([])),
            ("source", "is", json!(["walk", "controller"])),
            ("lastSeen", "after", json!([])),
            ("lastSeen", "between", json!(["2026-12-01T09:00:00.000Z"])),
        ] {
            assert_eq!(filter(field, operator, values), Ok(Vec::new()));
        }
        assert_eq!(filters(json!([])), Ok(Vec::new()));
    }

    #[test]
    fn a_filter_that_cannot_be_used_is_refused() {
        let refused = |filter: Result<Vec<Filter>, String>, refusal: &str| {
            assert_eq!(filter, Err(refusal.to_string()));
        };
        refused(filters(json!({})), FILTER_REFUSED);
        refused(filters(json!(["name"])), FILTER_REFUSED);
        let one = json!({ "field": "name", "operator": "is", "values": ["x"] });
        refused(
            filters(json!(vec![one; 21])),
            "Filter by at most 20 things at a time.",
        );
        refused(filter("color", "is", json!(["red"])), FILTER_REFUSED);
        refused(filter("name", "before", json!(["x"])), FILTER_REFUSED);
        refused(filter("name", "is", json!("x")), FILTER_REFUSED);
        refused(filter("name", "is", json!([7])), FILTER_REFUSED);
        refused(filter("name", "is", json!(vec!["x"; 101])), FILTER_REFUSED);
        refused(
            filter("name", "is", json!(["x".repeat(101)])),
            "Filter for at most 100 characters.",
        );
        refused(filter("site", "contains", json!([SITE])), FILTER_REFUSED);
        refused(filter("site", "is", json!(["Berlin"])), SITE_NOT_FOUND);
        refused(filter("source", "is_not", json!(["walk"])), FILTER_REFUSED);
        refused(filter("source", "is", json!(["dhcp"])), FILTER_REFUSED);
        refused(
            filter("lastSeen", "is", json!(["2026-12-01"])),
            FILTER_REFUSED,
        );
        refused(
            filter("lastSeen", "after", json!(["yesterday"])),
            "Pick a date to filter by.",
        );
    }
}
