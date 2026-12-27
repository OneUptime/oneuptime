//! Where a project's sensitive data goes (Node's `Server/Utils/DataSecurity/DataSecurityFlows.ts`
//! and `estimateOverlap` of `Fingerprint.ts`, at `9d77202ce4e`).
//!
//! Three kinds of edge, each from evidence OneUptime already has:
//!
//! - Uses: a service talks to a store, as the service map says;
//! - AI provider and external host: a service sends data out;
//! - Copy: one store holds values of another, found by comparing their fingerprints - never the
//!   values themselves. A copy runs from production to non-production when environments differ,
//!   and from the older store to the newer otherwise.
//!
//! A flow was last seen when a service last made the call, and a copy when the scans last found
//! the shared values in both stores. Flows not seen again for [`FLOW_RETENTION_IN_DAYS`] days are
//! dropped, unless their source could not be read. Each Uses flow also makes its service one of
//! the store's access entries ([`super::access`]), after a read of the service map that came to
//! its end; and that read says when a service last used each store ([`StoreCalls`]).

use super::access::{sync_traced_access, TracedUse};
use super::fingerprints::{counted, Fingerprint};
use super::kinds::{environment, kind, telemetry_store_key, traced_database_store_key};
use super::risk::Sensitivity;
use super::store::Store;
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::utf16_prefix;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::btree_map::{BTreeMap, Entry};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How long a flow is kept after it was last seen.
pub const FLOW_RETENTION_IN_DAYS: i64 = 30;
/// Two stores share data when their fingerprints overlap by at least this.
const COPY_OVERLAP_THRESHOLD: f64 = 0.5;
/// The most stores whose fingerprints are compared with each other.
const MAX_FINGERPRINTED_STORES: usize = 400;
/// The slots of a fingerprint.
const FINGERPRINT_SLOTS: usize = 128;
/// The chance two different values' minima agree on 16 bits anyway.
const CHANCE_AGREEMENT: f64 = 1.0 / 65_536.0;
/// How far back AI providers' calls are read.
const AI_WINDOW_IN_DAYS: i64 = 7;
/// The rows of the service map one read takes. It is read to its end.
const MAP_PAGE_ROWS: i64 = 1000;
/// The most data types one flow names.
const MAX_FLOW_DATA_TYPES: usize = 50;
/// How long after the last call on it the service map still says what services use. A quiet week
/// means that the traces stopped.
const MAP_SILENCE_IN_DAYS: i64 = 7;

/// The kinds of flow, as `DataSecurityFlow.kind` holds them.
pub mod flow_kind {
    /// A service uses a store.
    pub const USES: &str = "Uses";
    /// A service sends data to a model provider.
    pub const AI_PROVIDER: &str = "AI Provider";
    /// A service calls a host outside.
    pub const EXTERNAL_HOST: &str = "External Host";
    /// One store holds values of another.
    pub const COPY: &str = "Copy";
}

/// A flow as this evaluation found it (`FlowDraft`).
#[derive(Debug, Clone, PartialEq)]
pub struct FlowDraft {
    /// What identifies it within its project.
    pub flow_key: String,
    /// Its kind ([`flow_kind`]).
    pub kind: &'static str,
    /// The store data comes from.
    pub source: Option<Uuid>,
    /// The service that moves it.
    pub service_id: Option<Uuid>,
    /// The store it goes to.
    pub destination_store: Option<Uuid>,
    /// Where it goes, or who uses it, by name.
    pub destination: Option<String>,
    /// What it carries.
    pub data_type_ids: Vec<String>,
    /// How sensitive that is.
    pub sensitivity: Sensitivity,
    /// Whether the data was seen to go there.
    pub is_confirmed: bool,
    /// How much two stores share.
    pub overlap_percent: i32,
    /// How many calls made it.
    pub call_count: i64,
    /// When it was last seen, where what tells of it says so: just now where it does not.
    pub seen_at: Option<DateTime<Utc>>,
}

/// What the service map says: the flows its calls make, and when it last saw a call.
#[derive(Debug)]
struct MapCalls {
    flows: Vec<FlowDraft>,
    last: Option<DateTime<Utc>>,
}

/// When services were last seen using a project's stores.
#[derive(Debug)]
pub struct StoreCalls {
    /// The last call to each store that one is seen calling.
    last_to: HashMap<Uuid, DateTime<Utc>>,
    /// The last call to any database or host outside.
    last: Option<DateTime<Utc>>,
}

impl StoreCalls {
    fn of(map: &MapCalls) -> Self {
        let mut last_to: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
        for flow in map.flows.iter().filter(|flow| flow.kind == flow_kind::USES) {
            if let (Some(store), Some(at)) = (flow.source, flow.seen_at) {
                let last = last_to.entry(store).or_insert(at);
                *last = (*last).max(at);
            }
        }
        Self {
            last_to,
            last: map.last,
        }
    }

    /// When a service last used `store`, of which `known` was known before. None when none was
    /// ever seen using it, and once the map sees no calls any more: then nobody can say that the
    /// store is not used.
    pub(super) fn last_use(
        &self,
        store: Uuid,
        known: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        let sees_calls = self
            .last
            .is_some_and(|last| now - last < Duration::days(MAP_SILENCE_IN_DAYS));
        if sees_calls {
            known.max(self.last_to.get(&store).copied())
        } else {
            None
        }
    }
}

/// `estimateOverlap`: the share of their distinct values two sets have in common, by their
/// fingerprints; 0 for anything that is no fingerprint.
pub fn estimate_overlap(a: &[Value], b: &[Value]) -> f64 {
    if a.len() != FINGERPRINT_SLOTS || b.len() != FINGERPRINT_SLOTS {
        return 0.0;
    }
    let agreeing = a
        .iter()
        .zip(b)
        .filter(|(left, right)| match (left.as_i64(), right.as_i64()) {
            (Some(left), Some(right)) => left & 0xffff == right & 0xffff,
            _ => false,
        })
        .count();
    let share = agreeing as f64 / FINGERPRINT_SLOTS as f64;
    ((share - CHANCE_AGREEMENT) / (1.0 - CHANCE_AGREEMENT)).clamp(0.0, 1.0)
}

/// Production first; otherwise the store OneUptime knew of first.
fn copy_direction<'a>(a: &'a Store, b: &'a Store) -> (&'a Store, &'a Store) {
    let is_production = |store: &Store| store.environment == environment::PRODUCTION;
    if is_production(a) != is_production(b) {
        return if is_production(a) { (a, b) } else { (b, a) };
    }
    if a.first_seen_at.unwrap_or_default() <= b.first_seen_at.unwrap_or_default() {
        (a, b)
    } else {
        (b, a)
    }
}

/// `copyFlows`: the stores whose fingerprints overlap, two by two, in a project whose stores are
/// scanned every `scan_interval`.
pub fn copy_flows(stores: &[Store], scan_interval: Duration, now: DateTime<Utc>) -> Vec<FlowDraft> {
    let fingerprinted: Vec<(&Store, BTreeMap<&str, Fingerprint>)> = stores
        .iter()
        .map(|store| {
            let scanned_at = store.content_scanned_at.unwrap_or(now);
            let since = store.counted_since(now, scan_interval);
            let kept = store.fingerprints.as_ref();
            (store, counted(kept, scanned_at, since))
        })
        .filter(|(_, prints)| !prints.is_empty())
        .take(MAX_FINGERPRINTED_STORES)
        .collect();
    let mut drafts = Vec::new();
    for (index, (a, a_prints)) in fingerprinted.iter().enumerate() {
        for (b, b_prints) in &fingerprinted[index + 1..] {
            let mut best: f64 = 0.0;
            let mut shared: Vec<String> = Vec::new();
            let mut seen_at: Option<DateTime<Utc>> = None;
            for (data_type_id, left) in a_prints {
                let Some(right) = b_prints.get(data_type_id) else {
                    continue;
                };
                let overlap = estimate_overlap(left.slots, right.slots);
                if overlap >= COPY_OVERLAP_THRESHOLD {
                    shared.push((*data_type_id).to_string());
                    best = best.max(overlap);
                    // Until then both held it.
                    seen_at = seen_at.max(Some(left.found_at.min(right.found_at)));
                }
            }
            if shared.is_empty() {
                continue;
            }
            let (source, destination) = copy_direction(a, b);
            drafts.push(FlowDraft {
                flow_key: format!("copy:{}:{}", source.id, destination.id),
                kind: flow_kind::COPY,
                source: Some(source.id),
                service_id: None,
                destination_store: Some(destination.id),
                destination: None,
                data_type_ids: shared,
                sensitivity: a.held_sensitivity().max(b.held_sensitivity()),
                is_confirmed: true,
                overlap_percent: (best * 100.0).round() as i32,
                call_count: 0,
                seen_at,
            });
        }
    }
    drafts
}

/// A page of the calls services make to databases and to hosts outside, each with the items at
/// its two ends, after the call the page before ended with. An item's key says its kind too, so a
/// call has one item at each end.
const CALLS_PAGE: &str = r#"SELECT link."fromEntityKey", link."toEntityKey",
          link."relationshipType", link."callCount", link."lastSeenAt",
          service."displayName", service."resourceType", service."resourceId",
          target."entityType", target."identifyingAttributes"
   FROM "InventoryItemRelationship" AS link
   JOIN "InventoryItem" AS service ON service."projectId" = link."projectId"
    AND service."entityType" = 'service' AND service."entityKey" = link."fromEntityKey"
    AND service."deletedAt" IS NULL
   JOIN "InventoryItem" AS target ON target."projectId" = link."projectId"
    AND target."entityType" IN ('database', 'remote.service')
    AND target."entityKey" = link."toEntityKey" AND target."deletedAt" IS NULL
   WHERE link."projectId" = $1 AND link."deletedAt" IS NULL
     AND (link."fromEntityKey", link."toEntityKey", link."relationshipType") > ($2, $3, $4)
   ORDER BY link."fromEntityKey", link."toEntityKey", link."relationshipType"
   LIMIT $5"#;

/// A service's call to a database or to a host outside, as the service map has it.
#[derive(Debug)]
struct Call {
    from: String,
    to: String,
    relationship_type: String,
    call_count: Option<i32>,
    last_seen_at: Option<DateTime<Utc>>,
    service_name: Option<String>,
    resource_type: Option<String>,
    resource_id: Option<Uuid>,
    target_type: String,
    target_attributes: Option<Value>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Call {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            from: row.try_get("fromEntityKey")?,
            to: row.try_get("toEntityKey")?,
            relationship_type: row.try_get("relationshipType")?,
            call_count: row.try_get("callCount")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            service_name: row.try_get("displayName")?,
            resource_type: row.try_get("resourceType")?,
            resource_id: row.try_get("resourceId")?,
            target_type: row.try_get("entityType")?,
            target_attributes: row.try_get("identifyingAttributes")?,
        })
    }
}

impl Call {
    /// What `key` says of the database or the host.
    fn target(&self, key: &str) -> String {
        self.target_attributes
            .as_ref()
            .and_then(|attributes| attributes.get(key))
            .map(|value| match value {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    }

    /// The flow it makes: a store's use, or data sent to a host. None for a database that is no
    /// store of the project, and for a host without an address.
    fn flow(
        &self,
        by_store_key: &HashMap<&str, &Store>,
        by_address: &HashMap<String, &Store>,
    ) -> Option<FlowDraft> {
        let service_id = self
            .resource_id
            .filter(|_| self.resource_type.as_deref() == Some("Service"));
        let address = self.target("server.address").trim().to_lowercase();
        let call_count = i64::from(self.call_count.unwrap_or(0));
        if self.target_type != "database" {
            return (!address.is_empty()).then(|| FlowDraft {
                flow_key: format!("external:{}:{address}", self.from),
                kind: flow_kind::EXTERNAL_HOST,
                source: None,
                service_id,
                destination_store: None,
                destination: Some(address),
                data_type_ids: Vec::new(),
                sensitivity: Sensitivity::Public,
                is_confirmed: false,
                overlap_percent: 0,
                call_count,
                seen_at: self.last_seen_at,
            });
        }
        let namespace = self.target("db.namespace");
        let key = traced_database_store_key(
            &self.target("db.system.name"),
            &address,
            (!namespace.is_empty()).then_some(namespace.as_str()),
        );
        let store = by_store_key.get(key.as_str()).or_else(|| {
            (!address.is_empty())
                .then(|| by_address.get(&address))
                .flatten()
        })?;
        Some(FlowDraft {
            flow_key: format!("uses:{}:{}", store.id, self.from),
            kind: flow_kind::USES,
            source: Some(store.id),
            service_id,
            destination_store: None,
            destination: self.service_name.clone().filter(|name| !name.is_empty()),
            data_type_ids: store.first_data_types(MAX_FLOW_DATA_TYPES),
            sensitivity: store.held_sensitivity(),
            is_confirmed: false,
            overlap_percent: 0,
            call_count,
            seen_at: self.last_seen_at,
        })
    }
}

/// `storesByAddress`: database stores by the addresses services reach them at - a monitored
/// database's server address, and a cloud database's endpoints.
async fn stores_by_address<'a>(
    pool: &PgPool,
    project_id: Uuid,
    stores: &'a [Store],
) -> Result<HashMap<String, &'a Store>, sqlx::Error> {
    let mut by_address = HashMap::new();
    let by_server: HashMap<Uuid, &Store> = stores
        .iter()
        .filter_map(|store| Some((store.database_server_id?, store)))
        .collect();
    if !by_server.is_empty() {
        let servers: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "serverAddress" FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(by_server.keys().copied().collect::<Vec<Uuid>>())
        .fetch_all(pool)
        .await?;
        for (id, address) in servers {
            if let (Some(store), Some(address)) = (
                by_server.get(&id),
                address.filter(|address| !address.is_empty()),
            ) {
                by_address.insert(address.trim().to_lowercase(), *store);
            }
        }
    }
    let by_resource: HashMap<Uuid, &Store> = stores
        .iter()
        .filter_map(|store| Some((store.cloud_resource_id?, store)))
        .collect();
    if !by_resource.is_empty() {
        let resources: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
            r#"SELECT "_id", to_jsonb("cloudEndpoints") FROM "CloudResource"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(by_resource.keys().copied().collect::<Vec<Uuid>>())
        .fetch_all(pool)
        .await?;
        for (id, endpoints) in resources {
            let Some(store) = by_resource.get(&id) else {
                continue;
            };
            for endpoint in endpoints
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                by_address.insert(without_port(endpoint).trim().to_lowercase(), *store);
            }
        }
    }
    Ok(by_address)
}

/// `endpoint.replace(/:[0-9]{1,5}$/, "")`.
fn without_port(endpoint: &str) -> &str {
    match endpoint.rsplit_once(':') {
        Some((host, port))
            if (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            host
        }
        _ => endpoint,
    }
}

/// `serviceMapFlows`: which service calls which store, and which host outside. Every call of the
/// map, or an error: never the flows of a part of it.
async fn service_map_flows(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[Store],
) -> Result<MapCalls, sqlx::Error> {
    let by_address = stores_by_address(pool, project_id, stores).await?;
    let by_store_key: HashMap<&str, &Store> = stores
        .iter()
        .map(|store| (store.store_key.as_str(), store))
        .collect();
    let mut flows: BTreeMap<String, FlowDraft> = BTreeMap::new();
    let mut last_call: Option<DateTime<Utc>> = None;
    let mut after = <[String; 3]>::default();
    loop {
        let [from, to, relationship_type] = &after;
        let page: Vec<Call> = sqlx::query_as(CALLS_PAGE)
            .bind(project_id)
            .bind(from)
            .bind(to)
            .bind(relationship_type)
            .bind(MAP_PAGE_ROWS)
            .fetch_all(pool)
            .await?;
        let Some(last) = page.last() else {
            return Ok(MapCalls {
                flows: flows.into_values().collect(),
                last: last_call,
            });
        };
        last_call = last_call.max(page.iter().filter_map(|call| call.last_seen_at).max());
        after = [
            last.from.clone(),
            last.to.clone(),
            last.relationship_type.clone(),
        ];
        for flow in page
            .iter()
            .filter_map(|call| call.flow(&by_store_key, &by_address))
        {
            match flows.entry(flow.flow_key.clone()) {
                // The service calls the store in more than one of its databases.
                Entry::Occupied(mut known) => {
                    let known = known.get_mut();
                    known.call_count = known.call_count.saturating_add(flow.call_count);
                    known.seen_at = known.seen_at.max(flow.seen_at);
                }
                Entry::Vacant(place) => {
                    place.insert(flow);
                }
            }
        }
    }
}

/// Those of `ids` that are services of the project.
async fn services_among(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    let found: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Service" WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().collect())
}

/// `aiProviderFlows`: the model providers each service's LLM calls went to this week. Calls that
/// name no service are filed under their project, a host or another resource: their flow has no
/// service.
async fn ai_provider_flows(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    stores: &[Store],
    now: DateTime<Utc>,
) -> Result<Vec<FlowDraft>, String> {
    let since = now - Duration::days(AI_WINDOW_IN_DAYS);
    let mut statement = Statement::from_sql(
        "SELECT toString(primaryEntityId) AS filedUnder, toString(llmSystem) AS provider, \
                toUInt64(count()) AS calls FROM SpanItemV3 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND startTime >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(
        " AND isLlmSpan = 1 AND retentionDate >= now() GROUP BY primaryEntityId, llmSystem LIMIT 1000",
    );
    let rows: Vec<Value> = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::background())
        .await
        .map_err(|error| error.to_string())?;
    let filed_under = |row: &Value| Uuid::parse_str(row.get("filedUnder")?.as_str()?).ok();
    let ids: Vec<Uuid> = rows.iter().filter_map(filed_under).collect();
    let services = services_among(pool, project_id, &ids)
        .await
        .map_err(|error| error.to_string())?;
    let by_store_key: HashMap<&str, &Store> = stores
        .iter()
        .map(|store| (store.store_key.as_str(), store))
        .collect();
    let mut drafts = Vec::new();
    for row in &rows {
        let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
        let provider = text("provider").trim();
        let Some(id) = filed_under(row) else {
            continue;
        };
        if provider.is_empty() {
            continue;
        }
        let calls = match row.get("calls") {
            Some(Value::String(text)) => text.parse().unwrap_or(0),
            Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
            _ => 0,
        };
        let key = telemetry_store_key(&id.to_string(), kind::TELEMETRY_AI_CONVERSATIONS);
        let store = by_store_key.get(key.as_str());
        let sensitivity = store
            .map(|store| store.held_sensitivity())
            .unwrap_or_default();
        drafts.push(FlowDraft {
            flow_key: format!("ai:{id}:{}", provider.to_lowercase()),
            kind: flow_kind::AI_PROVIDER,
            source: store.map(|store| store.id),
            service_id: services.get(&id).copied(),
            destination_store: None,
            destination: Some(provider.to_string()),
            data_type_ids: store
                .map(|store| store.first_data_types(MAX_FLOW_DATA_TYPES))
                .unwrap_or_default(),
            sensitivity,
            is_confirmed: sensitivity >= Sensitivity::Confidential,
            overlap_percent: 0,
            call_count: calls,
            seen_at: None,
        });
    }
    Ok(drafts)
}

/// `computeProjectFlows`: the project's flows, worked out again and written; a source that
/// cannot be read is logged and leaves its flows as they are. Returns when services were last
/// seen using the stores, none when the service map could not be read.
pub async fn compute_project_flows(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    stores: &[Store],
    scan_interval: Duration,
    now: DateTime<Utc>,
) -> Result<Option<StoreCalls>, sqlx::Error> {
    let mut drafts: BTreeMap<String, FlowDraft> = BTreeMap::new();
    let mut add = |found: Vec<FlowDraft>| {
        for draft in found {
            drafts.insert(draft.flow_key.clone(), draft);
        }
    };
    let mut not_read: Vec<&str> = Vec::new();
    add(copy_flows(stores, scan_interval, now));
    let calls = match service_map_flows(pool, project_id, stores).await {
        Ok(map) => {
            let calls = StoreCalls::of(&map);
            add(map.flows);
            Some(calls)
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read the service map of project {project_id}: {error}"
            );
            not_read.extend([flow_kind::USES, flow_kind::EXTERNAL_HOST]);
            None
        }
    };
    let ai = match clickhouse {
        Some(clickhouse) => ai_provider_flows(pool, clickhouse, project_id, stores, now).await,
        None => Err("the telemetry database is not reachable from this process".to_string()),
    };
    match ai {
        Ok(found) => add(found),
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read AI provider calls of project {project_id}: {error}"
            );
            not_read.push(flow_kind::AI_PROVIDER);
        }
    }
    let drafts: Vec<FlowDraft> = drafts.into_values().collect();
    write(pool, project_id, &drafts, &not_read, now).await?;
    // The services seen using each store, as who can reach it.
    if !not_read.contains(&flow_kind::USES) {
        let uses = traced_uses(&drafts, now);
        if let Err(error) = sync_traced_access(pool, project_id, &uses, now).await {
            tracing::error!("DataSecurity: could not record the services using the stores of project {project_id}: {error}");
        }
    }
    Ok(calls)
}

/// `tracedUses`: the Uses flows, as the services they show calling each store.
fn traced_uses(drafts: &[FlowDraft], now: DateTime<Utc>) -> Vec<TracedUse> {
    drafts
        .iter()
        .filter(|draft| {
            draft.kind == flow_kind::USES
                && (draft.destination.is_some() || draft.service_id.is_some())
        })
        .filter_map(|draft| {
            Some(TracedUse {
                data_store_id: draft.source?,
                service_id: draft.service_id,
                service_name: draft.destination.clone().unwrap_or_default(),
                seen_at: draft.seen_at.unwrap_or(now),
            })
        })
        .collect()
}

async fn write(
    pool: &PgPool,
    project_id: Uuid,
    drafts: &[FlowDraft],
    not_read: &[&str],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let cutoff = now - Duration::days(FLOW_RETENTION_IN_DAYS);
    let mut current: Vec<&str> = Vec::new();
    for draft in drafts {
        let seen_at = draft.seen_at.unwrap_or(now);
        // A copy is there as long as the fingerprints that show it count.
        if seen_at < cutoff && draft.kind != flow_kind::COPY {
            continue;
        }
        let key = utf16_prefix(&draft.flow_key, 500);
        current.push(key);
        let written = sqlx::query(
            r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "flowKey", "kind",
                 "sourceDataStoreId", "serviceId", "destinationDataStoreId", "destination",
                 "dataTypeIds", "sensitivity", "isConfirmed", "overlapPercent", "callCount",
                 "firstSeenAt", "lastSeenAt", "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14, 'System')
               ON CONFLICT ("projectId", "flowKey") DO UPDATE SET
                 "kind" = EXCLUDED."kind",
                 "dataTypeIds" = EXCLUDED."dataTypeIds",
                 "sensitivity" = EXCLUDED."sensitivity",
                 "isConfirmed" = EXCLUDED."isConfirmed",
                 "overlapPercent" = EXCLUDED."overlapPercent",
                 "callCount" = EXCLUDED."callCount",
                 "destination" = COALESCE(EXCLUDED."destination", "DataSecurityFlow"."destination"),
                 "lastSeenAt" = GREATEST("DataSecurityFlow"."lastSeenAt", EXCLUDED."lastSeenAt"),
                 "deletedAt" = NULL"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(key)
        .bind(draft.kind)
        .bind(draft.source)
        .bind(draft.service_id)
        .bind(draft.destination_store)
        .bind(draft.destination.as_deref().map(|text| utf16_prefix(text, 500)))
        .bind(json!(draft.data_type_ids))
        .bind(draft.sensitivity.as_str())
        .bind(draft.is_confirmed)
        .bind(draft.overlap_percent)
        .bind(i32::try_from(draft.call_count.clamp(0, 2_000_000_000)).unwrap_or(i32::MAX))
        .bind(seen_at)
        .execute(pool)
        .await;
        if let Err(error) = written {
            tracing::error!(
                "DataSecurity: could not write flow {}: {error}",
                draft.flow_key
            );
        }
    }
    // Flows nobody has seen for a month are gone - not the ones seen just now, nor those of a
    // source that could not be read.
    sqlx::query(
        r#"DELETE FROM "DataSecurityFlow"
           WHERE "projectId" = $1 AND "lastSeenAt" < $2 AND "kind" <> ALL($3)
             AND "flowKey" <> ALL($4)"#,
    )
    .bind(project_id)
    .bind(cutoff)
    .bind(not_read)
    .bind(current)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::fingerprints::kept;
    use super::*;

    fn print(of: impl Fn(usize) -> i64) -> Value {
        Value::Array((0..FINGERPRINT_SLOTS).map(|slot| json!(of(slot))).collect())
    }

    fn store(environment: &str, first_seen: i64, fingerprint: Value) -> Store {
        Store {
            id: Uuid::new_v4(),
            environment: environment.to_string(),
            first_seen_at: DateTime::from_timestamp(first_seen, 0),
            fingerprints: Some(json!({ "email-address": fingerprint })),
            sensitivity: Some("Confidential".to_string()),
            ..Store::default()
        }
    }

    #[test]
    fn a_copy_runs_from_production_to_the_store_that_holds_its_values() {
        let same = print(|slot| slot as i64);
        let mostly = print(|slot| if slot < 96 { slot as i64 } else { 60_000 });
        let staging = store(environment::STAGING, 10, mostly);
        let production = store(environment::PRODUCTION, 20, same.clone());
        let other = store(environment::UNKNOWN, 5, print(|slot| 30_000 + slot as i64));
        let now = Utc::now();
        let day = Duration::days(1);
        let drafts = copy_flows(&[staging.clone(), production.clone(), other], day, now);
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].source, Some(production.id));
        assert_eq!(drafts[0].destination_store, Some(staging.id));
        assert_eq!(drafts[0].overlap_percent, 75);
        assert_eq!(drafts[0].sensitivity, Sensitivity::Confidential);
        // Neither serves production: the one OneUptime knew of first is the source.
        let newer = store(environment::STAGING, 30, same);
        let drafts = copy_flows(&[newer.clone(), staging.clone()], day, now);
        assert_eq!(drafts[0].source, Some(staging.id));
        assert!(estimate_overlap(&[], &[]).abs() < f64::EPSILON);
    }

    #[test]
    fn a_copy_was_last_seen_when_both_stores_were_last_found_to_hold_the_same() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let ago = |days: i64| now - Duration::days(days);
        let same = print(|slot| slot as i64);
        let holding = |found: &[(&str, i64)]| {
            let prints = found
                .iter()
                .map(|(id, days)| (id.to_string(), kept(&same, ago(*days))));
            Store {
                id: Uuid::new_v4(),
                fingerprints: Some(Value::Object(prints.collect())),
                ..Store::default()
            }
        };
        let all = holding(&[("email-address", 0), ("iban", 0), ("us-ssn", 0)]);
        let some = holding(&[("email-address", 9), ("iban", 5), ("us-ssn", 31)]);
        for stores in [[all.clone(), some.clone()], [some, all]] {
            let drafts = copy_flows(&stores, Duration::days(1), now);
            assert_eq!(drafts.len(), 1);
            assert_eq!(drafts[0].data_type_ids, ["email-address", "iban"]);
            assert_eq!(drafts[0].seen_at, Some(ago(5)));
        }
    }

    #[test]
    fn a_store_was_last_used_when_a_service_last_called_it_while_calls_are_seen() {
        let day = |number: i64| {
            DateTime::from_timestamp(1_767_225_600 + number * 86_400, 0).unwrap_or_default()
        };
        let now = day(100);
        let [used, forgotten] = [Uuid::new_v4(), Uuid::new_v4()];
        let call_on = |number: i64| FlowDraft {
            flow_key: format!("uses:{used}:{number}"),
            kind: flow_kind::USES,
            source: Some(used),
            service_id: None,
            destination_store: None,
            destination: None,
            data_type_ids: Vec::new(),
            sensitivity: Sensitivity::Public,
            is_confirmed: false,
            overlap_percent: 0,
            call_count: 1,
            seen_at: Some(day(number)),
        };
        let map = |last| {
            StoreCalls::of(&MapCalls {
                flows: vec![call_on(98), call_on(99), call_on(97)],
                last,
            })
        };
        let calls = map(Some(day(99)));
        assert_eq!(calls.last_use(used, None, now), Some(day(99)));
        assert_eq!(calls.last_use(used, Some(day(40)), now), Some(day(99)));
        // A call that has left the map stays known. A store no service ever called has none.
        assert_eq!(calls.last_use(forgotten, Some(day(0)), now), Some(day(0)));
        assert_eq!(calls.last_use(forgotten, None, now), None);
        // The map has seen no call for a week, or never saw one: nobody can tell any more.
        for silent in [Some(day(93)), None] {
            assert_eq!(map(silent).last_use(forgotten, Some(day(0)), now), None);
        }
    }

    #[test]
    fn an_endpoint_is_an_address_without_its_port() {
        assert_eq!(without_port("db.example.com:5432"), "db.example.com");
        assert_eq!(without_port("db.example.com"), "db.example.com");
        assert_eq!(without_port("db.example.com:port"), "db.example.com:port");
    }

    #[tokio::test]
    async fn services_among_excludes_soft_deleted_services(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let live_id = Uuid::new_v4();
        let deleted_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Flows', $1::text)"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        for (id, name, deleted) in [(live_id, "Live", false), (deleted_id, "Gone", true)] {
            sqlx::query(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceColor", "deletedAt")
                   VALUES ($1, 1, $2, $3, $1::text, '#000000', CASE WHEN $4 THEN NOW() ELSE NULL END)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(name)
            .bind(deleted)
            .execute(&pool)
            .await?;
        }
        let found = services_among(&pool, project_id, &[live_id, deleted_id]).await?;
        assert!(found.contains(&live_id));
        assert!(!found.contains(&deleted_id));
        Ok(())
    }
}
