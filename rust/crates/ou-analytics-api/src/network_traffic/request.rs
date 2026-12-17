//! What a Traffic page asks (`NetworkTrafficSummaryUtil.parseRequest`,
//! `NetworkTrafficFiltersUtil`): whose traffic, of which window, narrowed how.

use super::address_names::clean_name;
use crate::AnalyticsApiError;
use chrono::{DateTime, TimeDelta, Utc};
use ou_db_ch::parse_datetime_value;
use serde_json::{Map, Value};
use std::net::IpAddr;
use uuid::Uuid;

/// The longest window one request may cover: the flows' retention.
const MAX_RANGE_DAYS: i64 = 31;
/// The window when none is given.
const DEFAULT_WINDOW: TimeDelta = TimeDelta::minutes(60);

/// Narrowing the page to part of its traffic: each set field is one more condition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Filters {
    /// Traffic sent by this address.
    pub(super) source_ip: Option<String>,
    /// Traffic sent to this address.
    pub(super) destination_ip: Option<String>,
    /// Traffic to or from this address.
    pub(super) host_ip: Option<String>,
    /// One exporter: on the network's page, the traffic of an address that is no device yet.
    pub(super) exporter_ip: Option<String>,
    /// An application: an IP protocol, and with one that carries ports the service port, on
    /// either side.
    pub(super) protocol_number: Option<u32>,
    pub(super) port: Option<u32>,
    /// A device's page: traffic in or out through this interface (SNMP ifIndex).
    pub(super) interface_index: Option<u32>,
    /// A site's or the network's page: one device's traffic.
    pub(super) network_device_id: Option<String>,
}

/// A Traffic page's request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageRequest {
    /// A device's page.
    pub(super) network_device_id: Option<String>,
    /// A site's page. Neither: the whole network.
    pub(super) network_site_id: Option<String>,
    pub(crate) start: DateTime<Utc>,
    pub(crate) end: DateTime<Utc>,
    pub(super) filters: Filters,
}

impl PageRequest {
    pub(super) fn parse(
        body: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Self, AnalyticsApiError> {
        Ok(Self {
            filters: Filters::parse(body.get("filters"))?,
            ..Self::parse_window(body, now)?
        })
    }

    /// The page's device or site and its window, whatever it is narrowed by.
    pub(crate) fn parse_window(
        body: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Self, AnalyticsApiError> {
        let network_device_id = read_id(body, "networkDeviceId")?;
        let network_site_id = read_id(body, "networkSiteId")?;
        if network_device_id.is_some() && network_site_id.is_some() {
            return Err(bad_data("Ask for a device's traffic or a site's, not both"));
        }
        let end = read_date(body, "endTime")?.unwrap_or(now);
        let start = match read_date(body, "startTime")? {
            Some(start) => start,
            None => end - DEFAULT_WINDOW,
        };
        if end <= start {
            return Err(bad_data("endTime must be after startTime"));
        }
        if end - start > TimeDelta::days(MAX_RANGE_DAYS) {
            return Err(bad_data(format!(
                "The time range cannot be longer than {MAX_RANGE_DAYS} days"
            )));
        }
        Ok(Self {
            network_device_id,
            network_site_id,
            start,
            end,
            filters: Filters::default(),
        })
    }

    /// The width of the buckets traffic over time is summed in: whole minutes, about 120 a
    /// window (`getNetworkTrafficBucketSeconds`).
    pub(super) fn bucket_seconds(&self) -> i64 {
        let raw = div_ceil((self.end - self.start).num_seconds(), 120);
        (div_ceil(raw, 60) * 60).max(60)
    }
}

/// "Find an address": the page's scope and window, and the text typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FindRequest {
    pub(super) page: PageRequest,
    pub(super) query: String,
}

impl FindRequest {
    /// The page's request, without filters, and what was typed: one line of text, cut to the
    /// longest name a page shows.
    pub(super) fn parse(
        body: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Self, AnalyticsApiError> {
        let query = match body.get("query") {
            None | Some(Value::Null) => None,
            Some(Value::String(query)) => clean_name(query),
            Some(_) => return Err(bad_data("query must be text")),
        };
        let query = query.ok_or_else(|| bad_data("Type a name or an IP address to find."))?;
        Ok(Self {
            page: PageRequest::parse_window(body, now)?,
            query,
        })
    }
}

impl Filters {
    /// The filters a request carries, checked. Anything that is not one is refused, never
    /// ignored, which would widen what the page shows without saying so.
    fn parse(value: Option<&Value>) -> Result<Self, AnalyticsApiError> {
        let filters = match value {
            None | Some(Value::Null) => return Ok(Self::default()),
            Some(Value::Object(filters)) => filters,
            Some(_) => return Err(bad_data("filters must be an object")),
        };
        Ok(Self {
            source_ip: read_address(filters, "sourceIp")?,
            destination_ip: read_address(filters, "destinationIp")?,
            host_ip: read_address(filters, "hostIp")?,
            exporter_ip: read_address(filters, "exporterIp")?,
            protocol_number: read_whole_number(filters, "protocolNumber", 255)?,
            port: read_whole_number(filters, "port", 65_535)?,
            interface_index: read_whole_number(filters, "interfaceIndex", u32::MAX)?,
            network_device_id: match filters.get("networkDeviceId") {
                None | Some(Value::Null) => None,
                Some(id) => Some(
                    id.as_str()
                        .and_then(uuid_text)
                        .ok_or_else(|| bad_data("networkDeviceId is not a valid ID"))?,
                ),
            },
        })
    }
}

fn bad_data(message: impl Into<String>) -> AnalyticsApiError {
    AnalyticsApiError::BadData(message.into())
}

fn div_ceil(value: i64, by: i64) -> i64 {
    value.div_euclid(by) + i64::from(value.rem_euclid(by) != 0)
}

/// A field that is set: neither absent, null nor empty.
fn set<'a>(body: &'a Map<String, Value>, field: &str) -> Option<&'a Value> {
    body.get(field)
        .filter(|value| !value.is_null() && value.as_str() != Some(""))
}

fn uuid_text(text: &str) -> Option<String> {
    let id = Uuid::parse_str(text).ok()?.to_string();
    // As `ObjectID.isValidUUID` takes one: in its hyphenated form.
    id.eq_ignore_ascii_case(text).then_some(id)
}

fn read_id(body: &Map<String, Value>, field: &str) -> Result<Option<String>, AnalyticsApiError> {
    set(body, field)
        .map(|value| {
            value
                .as_str()
                .and_then(uuid_text)
                .ok_or_else(|| bad_data(format!("{field} is not a valid ID")))
        })
        .transpose()
}

fn read_date(
    body: &Map<String, Value>,
    field: &str,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    let Some(value) = set(body, field) else {
        return Ok(None);
    };
    if !value.is_string() {
        return Err(bad_data(format!("{field} must be a date")));
    }
    parse_datetime_value(value)
        .map(Some)
        .map_err(|_| bad_data(format!("{field} is not a valid date")))
}

/// An address, written as the flows are stored.
fn read_address(
    filters: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, AnalyticsApiError> {
    set(filters, field)
        .map(|value| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<IpAddr>().ok())
                .map(|address| address.to_string())
                .ok_or_else(|| bad_data(format!("{field} is not an IP address")))
        })
        .transpose()
}

fn read_whole_number(
    filters: &Map<String, Value>,
    field: &str,
    max: u32,
) -> Result<Option<u32>, AnalyticsApiError> {
    set(filters, field)
        .map(|value| {
            let number = value
                .as_f64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()));
            number
                .filter(|number| number.fract() == 0.0 && (0.0..=f64::from(max)).contains(number))
                .map(|number| number as u32)
                .ok_or_else(|| bad_data(format!("{field} must be a whole number from 0 to {max}")))
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const DEVICE: &str = "11111111-2222-3333-4444-555555555555";
    const SITE: &str = "66666666-7777-8888-9999-aaaaaaaaaaaa";

    fn now() -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + TimeDelta::days(20_000)
    }

    fn page(body: &Value) -> Result<PageRequest, String> {
        PageRequest::parse(body.as_object().unwrap_or(&Map::new()), now())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn a_page_is_a_device_s_a_site_s_or_the_network_s_past_hour() -> TestResult {
        let network = page(&json!({}))?;
        assert_eq!(network.network_device_id, None);
        assert_eq!(
            (network.start, network.end),
            (now() - DEFAULT_WINDOW, now())
        );
        assert_eq!(network.filters, Filters::default());
        let device = page(&json!({
            "networkDeviceId": DEVICE.to_uppercase(),
            "startTime": "2024-10-01T00:00:00.000Z",
            "endTime": "2024-10-02T00:00:00.000Z",
        }))?;
        assert_eq!(device.network_device_id.as_deref(), Some(DEVICE));
        assert_eq!(device.end - device.start, TimeDelta::days(1));
        Ok(())
    }

    #[test]
    fn what_is_not_a_request_is_refused_in_words() {
        for (body, why) in [
            (
                json!({"networkDeviceId": DEVICE, "networkSiteId": SITE}),
                "Ask for a device's traffic or a site's, not both",
            ),
            (
                json!({"networkSiteId": "mumbai"}),
                "networkSiteId is not a valid ID",
            ),
            (json!({"endTime": 5}), "endTime must be a date"),
            (
                json!({"startTime": "yesterday"}),
                "startTime is not a valid date",
            ),
            (
                json!({"startTime": "2024-10-05T00:00:00Z"}),
                "endTime must be after startTime",
            ),
            (
                json!({"startTime": "2024-08-01T00:00:00Z"}),
                "The time range cannot be longer than 31 days",
            ),
            (json!({"filters": []}), "filters must be an object"),
            (
                json!({"filters": {"hostIp": "fileserver"}}),
                "hostIp is not an IP address",
            ),
            (
                json!({"filters": {"port": 70_000}}),
                "port must be a whole number from 0 to 65535",
            ),
            (
                json!({"filters": {"protocolNumber": 6.5}}),
                "protocolNumber must be a whole number from 0 to 255",
            ),
            (
                json!({"filters": {"networkDeviceId": "router"}}),
                "networkDeviceId is not a valid ID",
            ),
        ] {
            assert_eq!(page(&body), Err(why.to_string()), "{body}");
        }
    }

    #[test]
    fn filters_are_read_as_the_flows_are_stored() -> TestResult {
        let filters = page(&json!({"filters": {
            "sourceIp": " 2001:DB8:0::5 ",
            "destinationIp": "",
            "port": "443",
            "protocolNumber": 6,
            "interfaceIndex": 4_294_967_295u32,
            "networkDeviceId": DEVICE,
        }}))?
        .filters;
        assert_eq!(
            filters,
            Filters {
                source_ip: Some("2001:db8::5".to_string()),
                protocol_number: Some(6),
                port: Some(443),
                interface_index: Some(u32::MAX),
                network_device_id: Some(DEVICE.to_string()),
                ..Filters::default()
            }
        );
        Ok(())
    }

    #[test]
    fn traffic_over_time_has_about_120_points_a_window() -> TestResult {
        let mut request = page(&json!({}))?;
        for (window, seconds) in [
            (TimeDelta::minutes(5), 60),
            (TimeDelta::hours(1), 60),
            (TimeDelta::days(1), 12 * 60),
            (TimeDelta::days(31), 372 * 60),
        ] {
            request.start = request.end - window;
            assert_eq!(request.bucket_seconds(), seconds, "{window}");
        }
        Ok(())
    }

    #[test]
    fn an_address_is_found_by_one_line_of_text() {
        let find = |body: Value| {
            FindRequest::parse(body.as_object().unwrap_or(&Map::new()), now())
                .map(|request| request.query)
                .map_err(|error| error.to_string())
        };
        assert_eq!(
            find(json!({"query": "  payroll \n saas ", "filters": "ignored"})),
            Ok("payroll saas".to_string())
        );
        for query in [json!(null), json!(""), json!("  ")] {
            assert_eq!(
                find(json!({ "query": query })),
                Err("Type a name or an IP address to find.".to_string())
            );
        }
        assert_eq!(
            find(json!({"query": ["a"]})),
            Err("query must be text".to_string())
        );
    }
}
