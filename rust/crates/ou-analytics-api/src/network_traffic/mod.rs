//! The Traffic pages' reads of the stored flows (`NetworkTrafficSummary.ts`): a device's, a
//! site's or the whole network's traffic over a window, and "find an address" by its name.
//!
//! - A device's page needs the device, readable by the caller in the caller's project, and
//!   reads its flows only.
//! - A site's page needs the site, readable likewise, and reads the flows of its devices the
//!   caller can read: a site with none reads nothing, never everything.
//! - The network's page reads every device the caller can read, and, for a caller who reads
//!   the whole project, the flows of exporters that are no device yet.

mod address_names;
mod flows;
mod request;
pub(crate) mod usage;

use crate::audit_log_access::interaction_props_for_caller;
use crate::caller::RequestCaller;
use crate::cloud_cost::accounts::refused_by_store;
use crate::scope::{TelemetryReadScope, TelemetryServiceFilter, NO_RESOURCE_ID};
use crate::telemetry_api::authorize_guarded_caller;
use crate::{AnalyticsApiError, AnalyticsApiState};
use address_names::{canonical_address, AddressName, NameReader, Source};
use axum::extract::State;
use axum::Json;
use chrono::{SecondsFormat, Utc};
use flows::{refused, Aggregates, Flows, Sender, FIND_LIMIT};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_wire::{copy_safe_json_value, LIMIT_PER_PROJECT};
use request::FindRequest;
pub(crate) use request::PageRequest;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The most addresses whose traffic is read to answer "find an address".
const MAX_CANDIDATES: usize = 200;

/// Who reads a page: their project, and what of it they may read.
pub(crate) struct Reader {
    pub(crate) project_id: String,
    scope: TelemetryReadScope,
    props: InteractionProps,
    pool: PgPool,
}

type Row = Map<String, Value>;

impl Reader {
    /// The reader of `table`, a ClickHouse table of what devices report.
    pub(crate) async fn of(
        state: &AnalyticsApiState,
        caller: &RequestCaller,
        body: &Value,
        table: &str,
    ) -> Result<Self, AnalyticsApiError> {
        let (caller, project_id, scope) =
            authorize_guarded_caller(caller, Some(body), table, "Project not found in request")
                .await?;
        let pool = state.pg_pool().cloned().ok_or_else(|| {
            AnalyticsApiError::Internal("Traffic pages need PostgreSQL, which is not set up".into())
        })?;
        Ok(Self {
            project_id,
            scope,
            props: interaction_props_for_caller(&caller),
            pool,
        })
    }

    /// The rows of `table` the caller may read, of those `query` asks for.
    async fn read(
        &self,
        table: &str,
        query: Row,
        select: &[&str],
        limit: usize,
    ) -> Result<Vec<Row>, AnalyticsApiError> {
        self.read_as(table, query, select, limit, None, &self.props)
            .await
    }

    /// The rows of `table` in the caller's project that `props` may read, of those `query` asks
    /// for, in `sort`'s order.
    async fn read_as(
        &self,
        table: &str,
        mut query: Row,
        select: &[&str],
        limit: usize,
        sort: Option<&Row>,
        props: &InteractionProps,
    ) -> Result<Vec<Row>, AnalyticsApiError> {
        let table = find_pg_table(table).ok_or_else(|| {
            AnalyticsApiError::Internal(format!("{table} missing from Schema-IR"))
        })?;
        query.insert("projectId".to_string(), json!(self.project_id));
        let select: Row = select
            .iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                sort,
                0,
                u32::try_from(limit).unwrap_or(LIMIT_PER_PROJECT),
                props,
                false,
            )
            .await
            .map_err(refused_by_store)?;
        Ok(found.rows)
    }

    /// Refuses a page of a record the caller cannot read, as one that is not there.
    async fn need(&self, table: &str, id: &str, what: &str) -> Result<(), AnalyticsApiError> {
        let rows = self.read(table, with_id(json!(id)), &["_id"], 1).await?;
        if rows.is_empty() {
            return Err(AnalyticsApiError::NotFound(format!("{what} not found")));
        }
        Ok(())
    }

    /// The devices whose flows the page reads: the page's, less what the caller may not read
    /// (`getPageScope`).
    pub(crate) async fn devices(
        &self,
        page: &PageRequest,
    ) -> Result<TelemetryServiceFilter, AnalyticsApiError> {
        let page_devices = if let Some(device) = &page.network_device_id {
            self.need("NetworkDevice", device, "Network device").await?;
            Some(vec![device.clone()])
        } else if let Some(site) = &page.network_site_id {
            self.need("NetworkSite", site, "Network site").await?;
            let query = Map::from_iter([("siteId".to_string(), json!(site))]);
            let limit = usize::try_from(LIMIT_PER_PROJECT).unwrap_or(usize::MAX);
            let devices = self.read("NetworkDevice", query, &["_id"], limit).await?;
            Some(devices.iter().map(|device| text(device, "_id")).collect())
        } else {
            None
        };
        let mut devices = self.scope.to_service_filter(page_devices.as_deref(), None);
        // A site with no devices, or none the caller may read: an empty request would be read
        // as every device.
        if page_devices.is_some_and(|devices| devices.is_empty()) {
            devices.service_ids = Some(vec![NO_RESOURCE_ID.to_string()]);
        }
        Ok(devices)
    }

    fn names<'a>(&'a self, page: &PageRequest) -> NameReader<'a> {
        NameReader {
            pool: &self.pool,
            project_id: &self.project_id,
            props: &self.props,
            window: (page.start, page.end),
        }
    }

    /// Whether an ID is the project's own: what the rows of an exporter that is no device yet
    /// have for one.
    fn is_no_device(&self, id: &str) -> bool {
        id.is_empty() || id.eq_ignore_ascii_case(&self.project_id)
    }

    /// The names of the devices among `ids`, by ID.
    async fn device_names<'a>(
        &self,
        ids: impl Iterator<Item = &'a str>,
    ) -> Result<BTreeMap<String, String>, AnalyticsApiError> {
        let ids: BTreeSet<String> = ids
            .filter(|id| !self.is_no_device(id) && uuid::Uuid::parse_str(id).is_ok())
            .map(str::to_lowercase)
            .collect();
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let count = ids.len();
        let query = with_id(json!({ "_type": "Includes", "value": ids }));
        let rows = self
            .read("NetworkDevice", query, &["_id", "name"], count)
            .await?;
        Ok(rows
            .iter()
            .map(|row| (text(row, "_id").to_lowercase(), text(row, "name")))
            .filter(|(_, name)| !name.is_empty())
            .collect())
    }

    /// The page's interfaces with the names and speeds the device's last SNMP walk gave them.
    /// One of a device that is not walked keeps its bare index.
    async fn name_interfaces(
        &self,
        network_device_id: &str,
        interfaces: Vec<(u64, Row)>,
    ) -> Result<Vec<Value>, AnalyticsApiError> {
        if interfaces.is_empty() {
            return Ok(Vec::new());
        }
        let indexes: Vec<u64> = interfaces.iter().map(|(index, _)| *index).collect();
        let count = indexes.len();
        let query = Map::from_iter([
            ("networkDeviceId".to_string(), json!(network_device_id)),
            (
                "interfaceIndex".to_string(),
                json!({ "_type": "Includes", "value": indexes }),
            ),
        ]);
        let select = ["interfaceIndex", "name", "alias", "speedInMbps"];
        let walked = self.read("NetworkInterface", query, &select, count).await?;
        Ok(interfaces
            .into_iter()
            .map(|(index, mut row)| {
                let named = walked.iter().find(|walked| {
                    walked.get("interfaceIndex").and_then(Value::as_u64) == Some(index)
                });
                for column in ["name", "alias"] {
                    if let Some(name) = named.map(|it| text(it, column)).filter(|it| !it.is_empty())
                    {
                        row.insert(column.to_string(), json!(name));
                    }
                }
                let speed = named.and_then(|it| it.get("speedInMbps"));
                if let Some(speed) = speed.filter(|it| it.as_f64().is_some_and(|it| it > 0.0)) {
                    row.insert("speedInMbps".to_string(), speed.clone());
                }
                Value::Object(row)
            })
            .collect())
    }

    /// A device's or an exporter's row: an exporter that is no device yet has neither an ID
    /// nor a name.
    fn sender(&self, sender: &Sender, names: &BTreeMap<String, String>) -> Value {
        let mut row = sender.row.clone();
        row.insert("exporterIp".to_string(), json!(sender.exporter_ip));
        let id = &sender.network_device_id;
        if !self.is_no_device(id) {
            row.insert("networkDeviceId".to_string(), json!(id));
            if let Some(name) = names.get(&id.to_lowercase()) {
                row.insert("name".to_string(), json!(name));
            }
        }
        Value::Object(row)
    }

    /// Every address the page shows, each once, in the order it shows them: the addresses its
    /// filters name, its sources, destinations and both ends of its conversations, and the
    /// exporters that are no device yet.
    fn page_addresses(
        &self,
        page: &PageRequest,
        aggregates: &Aggregates,
        sources: &[Sender],
    ) -> Vec<String> {
        let filters = &page.filters;
        let filtered = [
            &filters.source_ip,
            &filters.destination_ip,
            &filters.host_ip,
            &filters.exporter_ip,
        ];
        let listed = [&aggregates.top_sources, &aggregates.top_destinations]
            .into_iter()
            .flatten()
            .map(|row| &row["ip"]);
        let talking = aggregates
            .top_conversations
            .iter()
            .flat_map(|row| [&row["sourceIp"], &row["destinationIp"]]);
        let exporters = aggregates
            .top_devices
            .iter()
            .chain(sources)
            .filter(|sender| self.is_no_device(&sender.network_device_id))
            .map(|sender| sender.exporter_ip.as_str());
        let mut addresses: Vec<String> = Vec::new();
        for address in filtered
            .into_iter()
            .filter_map(Option::as_deref)
            .chain(listed.chain(talking).filter_map(Value::as_str))
            .chain(exporters)
        {
            if !address.is_empty() && !addresses.iter().any(|known| known == address) {
                addresses.push(address.to_string());
            }
        }
        addresses
    }
}

fn with_id(id: Value) -> Row {
    Map::from_iter([("_id".to_string(), id)])
}

fn text(row: &Row, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// `POST /network-traffic/summary`
pub(crate) async fn summary(
    State(state): State<Arc<AnalyticsApiState>>,
    caller: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, AnalyticsApiError> {
    const TOOK_TOO_LONG: &str = "Summing this much traffic took longer than 45 seconds. Pick a \
                                 shorter time range, or narrow it to one device or address.";
    let reader = Reader::of(&state, &caller, &raw_body, "NetworkFlowV1").await?;
    let now = Utc::now();
    let page = PageRequest::parse(&body_of(&raw_body), now)?;
    let devices = reader.devices(&page).await?;
    let flows = Flows {
        client: &state.client,
        project_id: &reader.project_id,
        devices: &devices,
        page: &page,
    };
    let (mut aggregates, sources, last_flow_at) =
        tokio::try_join!(flows.aggregates(), flows.sources(now), async {
            match &page.network_device_id {
                Some(device) => flows.last_flow_at(device).await,
                None => Ok(None),
            }
        })
        .map_err(|error| refused(error, TOOK_TOO_LONG))?;

    let interfaces = std::mem::take(&mut aggregates.top_interfaces);
    let top_interfaces = match &page.network_device_id {
        Some(device) => reader.name_interfaces(device, interfaces).await?,
        None => Vec::new(),
    };
    let senders = aggregates.top_devices.iter().chain(&sources);
    let names = reader
        .device_names(senders.map(|sender| sender.network_device_id.as_str()))
        .await?;
    let addresses = reader.page_addresses(&page, &aggregates, &sources);
    let address_names: Map<String, Value> = reader
        .names(&page)
        .resolve(&addresses, &aggregates.dns_names)
        .await
        .iter()
        .map(|(address, name)| (address.clone(), name.to_json()))
        .collect();
    let named = |senders: &[Sender]| -> Vec<Value> {
        senders
            .iter()
            .map(|sender| reader.sender(sender, &names))
            .collect()
    };
    Ok(Json(json!({
        "windowStartAt": page.start.to_rfc3339_opts(SecondsFormat::Millis, true),
        "windowEndAt": page.end.to_rfc3339_opts(SecondsFormat::Millis, true),
        "bucketSeconds": page.bucket_seconds(),
        "totals": aggregates.totals,
        "maxSamplingRate": aggregates.max_sampling_rate,
        "series": aggregates.series,
        "topSources": aggregates.top_sources,
        "topDestinations": aggregates.top_destinations,
        "topConversations": aggregates.top_conversations,
        "topApplications": aggregates.top_applications,
        "topInterfaces": top_interfaces,
        "topDevices": named(&aggregates.top_devices),
        "sources": named(&sources),
        "lastFlowAt": last_flow_at,
        "addressNames": address_names,
    })))
}

/// `POST /network-traffic/find-address`: the addresses of the page's window whose name holds
/// the text (a name someone gave it, a record of the inventory holding it, or the DNS name its
/// flows carried), busiest first, each with the name the page calls it. An address typed is its
/// own answer, when the window has its traffic.
pub(crate) async fn find_address(
    State(state): State<Arc<AnalyticsApiState>>,
    caller: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, AnalyticsApiError> {
    const TOOK_TOO_LONG: &str =
        "Searching this much traffic took longer than 45 seconds. Pick a shorter time range.";
    let reader = Reader::of(&state, &caller, &raw_body, "NetworkFlowV1").await?;
    let FindRequest { page, query } = FindRequest::parse(&body_of(&raw_body), Utc::now())?;
    let devices = reader.devices(&page).await?;
    let flows = Flows {
        client: &state.client,
        project_id: &reader.project_id,
        devices: &devices,
        page: &page,
    };
    let names = reader.names(&page);
    let typed_address = canonical_address(&query);
    let (mut candidates, dns_names) = match typed_address {
        Some(address) => (vec![address.to_string()], BTreeMap::new()),
        None => {
            let (by_dns, by_name) =
                tokio::join!(flows.addresses_by_dns_name(&query), names.find(&query));
            let by_dns = by_dns.map_err(|error| refused(error, TOOK_TOO_LONG))?;
            let mut candidates: Vec<String> = by_dns.keys().cloned().collect();
            candidates.extend(by_name.into_iter().filter(|it| !by_dns.contains_key(it)));
            (candidates, by_dns)
        }
    };
    candidates.truncate(MAX_CANDIDATES);
    let found = flows
        .traffic_of(&candidates)
        .await
        .map_err(|error| refused(error, TOOK_TOO_LONG))?;
    let addresses: Vec<String> = found.iter().map(|(address, _)| address.clone()).collect();
    let named = names.resolve(&addresses, &dns_names).await;
    let matches: Vec<Value> = found
        .iter()
        .take(FIND_LIMIT)
        .filter_map(|(address, octets)| {
            let name = named.get(address);
            let called = name.and_then(AddressName::name).unwrap_or_default();
            // An address typed needs no name; a name typed found a named one.
            (typed_address.is_some() || !called.is_empty()).then(|| {
                let source = name.and_then(AddressName::source).unwrap_or(Source::Dns);
                json!({
                    "address": address,
                    "name": called,
                    "source": source.as_str(),
                    "octets": octets,
                })
            })
        })
        .collect();
    Ok(Json(json!({ "matches": matches })))
}

/// A request's body, without the keys that could change what an object is.
pub(crate) fn body_of(raw_body: &Value) -> Row {
    match copy_safe_json_value(raw_body) {
        Value::Object(body) => body,
        _ => Map::new(),
    }
}
