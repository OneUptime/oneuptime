//! A Traffic page's Meraki side (`NetworkTrafficUsageSummary.ts` at 9d77202ce4e): `POST
//! /network-traffic/usage-summary`, the page of a device, a site or the whole network from what
//! the project's Meraki connections read, and `POST /network-traffic/usage-list`, a page of one
//! of its whole lists.
//!
//! Whose traffic it is is decided as for flows ([`Reader::devices`]): a device's page needs the
//! device, readable by the caller; a site's page the site, and reads its devices; the whole
//! network's page every device the caller can read and, for a caller who reads the whole
//! project, the traffic of appliances that are no device in OneUptime. The caller's read scope
//! of `NetworkTrafficUsage` is applied on top.
//!
//! Whether the page has the source at all: none for a caller who may not read the project's
//! connections, nor in a project without one. The whole network's page has it as soon as there
//! is a connection (its status shows while the first read runs); a site's only when a
//! connection read traffic of it. A device's page has it when a connection read traffic of it,
//! and, in a project that reads Meraki, says which appliance the device is, or that it is none
//! yet, so a router added by hand can be linked to its appliance from its own page.

mod connection;
mod reads;
mod request;

use super::flows::refused;
use super::{body_of, Reader};
use crate::caller::RequestCaller;
use crate::scope::TelemetryServiceFilter;
use crate::{AnalyticsApiError, AnalyticsApiState};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use connection::{
    device_appliance, uplinks_read_to, DeviceIdentity, PageConnection, LINKABLE_APPLIANCE_DAYS,
};
use ou_db_pg::InteractionProps;
use reads::UsageQuery;
use request::{ListRequest, UsageKind, UsageRequest};
use serde_json::{json, Map, Value};

type Row = Map<String, Value>;

/// The ClickHouse table the page reads, and whose read permission it is read by.
const TABLE: &str = "NetworkTrafficUsageV1";
/// The most connections a page says how they are doing.
const CONNECTION_LIMIT: usize = 100;
/// The shortest bucket there is: one uplink window (`NETWORK_TRAFFIC_USAGE_UPLINK_WINDOW_SECONDS`).
const UPLINK_WINDOW_SECONDS: i64 = 300;
const SUMMARY_TOOK_TOO_LONG: &str = "Summing this much traffic took longer than 45 seconds. Pick a shorter time range, or narrow it to one network.";
const LIST_TOOK_TOO_LONG: &str = "Listing this much traffic took longer than 45 seconds. Pick a shorter time range, or search for fewer rows.";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The chart's bucket width: what the flow pages use, but never shorter than one uplink window,
/// which a narrower bucket would draw as a spike and a gap (`getNetworkTrafficUsageBucketSeconds`).
fn bucket_seconds(request: &UsageRequest) -> i64 {
    request.page.bucket_seconds().max(UPLINK_WINDOW_SECONDS)
}

/// The summary of a page without this source: nothing else is filled in
/// (`getUnavailableNetworkTrafficUsageSummary`).
fn unavailable(request: &UsageRequest) -> Map<String, Value> {
    let empty_totals = json!({ "sentOctets": 0, "receivedOctets": 0 });
    let summary = json!({
        "isAvailable": false,
        "windowStartAt": iso(request.page.start),
        "windowEndAt": iso(request.page.end),
        "bucketSeconds": bucket_seconds(request),
        "totals": { "sentOctets": 0, "receivedOctets": 0, "flows": 0 },
        "primaryKind": UsageKind::Uplink.as_str(),
        "applicationTotals": empty_totals,
        "clientTotals": empty_totals,
        "series": [],
        "topNetworks": [],
        "topUplinks": [],
        "uplinkInterfaces": [],
        "uplinkSeries": [],
        "topApplications": [],
        "topDestinations": [],
        "topClients": [],
        "topConversations": [],
        "networkCount": 0,
        "applicationCount": 0,
        "clientCount": 0,
        "lastUplinkAt": null,
        "lastAnalyticsAt": null,
        "uplinksReadTo": null,
        "connections": [],
    });
    summary.as_object().cloned().unwrap_or_default()
}

/// A page the caller may read: the project's connections, and the devices whose traffic it is.
struct Page {
    connections: Vec<Row>,
    devices: TelemetryServiceFilter,
}

impl Reader {
    /// Whose traffic a request is of, as the caller may read it, or `None` for a page without
    /// this source: no connection the caller may read (`resolvePage`). A caller who may not read
    /// the connections may not read the traffic they bring in either.
    async fn usage_page(&self, request: &UsageRequest) -> Result<Option<Page>, AnalyticsApiError> {
        let oldest_first = Map::from_iter([("createdAt".to_string(), json!("ASC"))]);
        let connections = self
            .read_as(
                "NetworkControllerConnection",
                Map::new(),
                &[
                    "_id",
                    "name",
                    "provider",
                    "config",
                    "isEnabled",
                    "createdAt",
                    "lastPulledAt",
                    "lastSuccessfulPullAt",
                    "lastError",
                    "lastPullResult",
                ],
                CONNECTION_LIMIT,
                Some(&oldest_first),
                &self.props,
            )
            .await;
        let connections = match connections {
            Ok(connections) => connections,
            Err(AnalyticsApiError::NotAuthorized(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        if connections.is_empty() {
            return Ok(None);
        }
        Ok(Some(Page {
            connections,
            devices: self.devices(&request.page).await?,
        }))
    }

    /// What a device says about the appliance it may be, read as the server once the caller was
    /// found to read the device: the columns are inputs to the answer, never returned as they
    /// are (`readDeviceIdentity`).
    async fn device_identity(&self, device_id: &str) -> Result<DeviceIdentity, AnalyticsApiError> {
        let query = Map::from_iter([("_id".to_string(), json!(device_id))]);
        let rows = self
            .read_as(
                "NetworkDevice",
                query,
                &["_id", "serialNumber", "discoveredDetails"],
                1,
                None,
                &InteractionProps::root(),
            )
            .await?;
        Ok(DeviceIdentity::of(rows.first()))
    }
}

/// `POST /network-traffic/usage-summary`
pub(crate) async fn summary(
    state: &AnalyticsApiState,
    caller: &RequestCaller,
    raw_body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let reader = Reader::of(state, caller, raw_body, TABLE).await?;
    let now = Utc::now();
    let request = UsageRequest::parse(&body_of(raw_body), now)?;
    let unavailable = unavailable(&request);
    let Some(page) = reader.usage_page(&request).await? else {
        return Ok(Value::Object(unavailable));
    };
    let connections: Vec<PageConnection> = page
        .connections
        .iter()
        .map(|connection| PageConnection::of(connection, now))
        .collect();
    let query = UsageQuery {
        client: &state.client,
        project_id: &reader.project_id,
        devices: &page.devices,
        start: request.page.start,
        end: request.page.end,
        filters: &request.filters,
    };
    let freshness = query
        .freshness(now)
        .await
        .map_err(|error| refused(error, SUMMARY_TOOK_TOO_LONG))?;
    let device_id = request.page.network_device_id.clone();

    if !request.is_page_of_all()
        && freshness.last_uplink_at.is_none()
        && freshness.last_analytics_at.is_none()
    {
        let Some(device_id) = device_id else {
            return Ok(Value::Object(unavailable));
        };
        // A device none of whose traffic is filed: the appliance it is, when its traffic is
        // about to be (a link made a moment ago), or none (`getUnfiledDeviceAppliance`).
        let identity = reader.device_identity(&device_id).await?;
        let serials = identity.serials();
        let known = match identity.is_other_kind_of_device() || serials.is_empty() {
            true => Vec::new(),
            false => {
                let whole_project = reader.scope.to_service_filter(None, None);
                let reads = UsageQuery {
                    devices: &whole_project,
                    ..query
                };
                reads
                    .appliances(now - TimeDelta::days(LINKABLE_APPLIANCE_DAYS), &serials)
                    .await
                    .map_err(|error| refused(error, SUMMARY_TOOK_TOO_LONG))?
            }
        };
        let mut answer = unavailable;
        if let Some(appliance) = device_appliance(&identity, false, &[], &known) {
            answer.insert("deviceAppliance".into(), appliance);
        }
        return Ok(Value::Object(answer));
    }

    let primary_kind = match freshness.last_uplink_at {
        Some(_) => UsageKind::Uplink,
        None => UsageKind::Application,
    };
    let bucket_seconds = bucket_seconds(&request);
    let aggregates = query
        .aggregates(bucket_seconds, primary_kind)
        .await
        .map_err(|error| refused(error, SUMMARY_TOOK_TOO_LONG))?;

    let mut answer = Map::new();
    answer.insert("isAvailable".into(), json!(true));
    answer.insert("windowStartAt".into(), json!(iso(request.page.start)));
    answer.insert("windowEndAt".into(), json!(iso(request.page.end)));
    answer.insert("bucketSeconds".into(), json!(bucket_seconds));
    answer.extend(aggregates.fields);
    if let Some(device_id) = &device_id {
        let identity = reader.device_identity(device_id).await?;
        if let Some(appliance) = device_appliance(&identity, true, &aggregates.top_uplinks, &[]) {
            answer.insert("deviceAppliance".into(), appliance);
        }
    }
    answer.insert("lastUplinkAt".into(), json!(freshness.last_uplink_at));
    answer.insert("lastAnalyticsAt".into(), json!(freshness.last_analytics_at));
    answer.insert(
        "uplinksReadTo".into(),
        json!(uplinks_read_to(&connections, &freshness.uplink_ends)),
    );
    answer.insert(
        "connections".into(),
        connections.iter().map(PageConnection::to_json).collect(),
    );
    Ok(Value::Object(answer))
}

/// `POST /network-traffic/usage-list`: one page of a page's whole list, every network,
/// application or client its top list shows ten of, searched and sorted by the database, under
/// the page's own rules of whose traffic it is (`list`).
pub(crate) async fn list(
    state: &AnalyticsApiState,
    caller: &RequestCaller,
    raw_body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let reader = Reader::of(state, caller, raw_body, TABLE).await?;
    let request = ListRequest::parse(&body_of(raw_body), Utc::now())?;
    let Some(page) = reader.usage_page(&request.usage).await? else {
        return Ok(json!({
            "list": request.list.as_str(),
            "count": 0,
            "networks": [],
            "applications": [],
            "clients": [],
        }));
    };
    UsageQuery {
        client: &state.client,
        project_id: &reader.project_id,
        devices: &page.devices,
        start: request.usage.page.start,
        end: request.usage.page.end,
        filters: &request.usage.filters,
    }
    .list(&request)
    .await
    .map_err(|error| refused(error, LIST_TOOK_TOO_LONG))
}
