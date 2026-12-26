//! The Discovered Devices page (`POST /network-discovered-device/...`, Node's
//! `NetworkDiscoveredDeviceAPI`): the devices a project's switches, routers and network
//! controllers have seen, which of them OneUptime monitors, and which the network map leaves out.
//!
//! Every route acts as the person who asks, so none takes an API key, and tells them of the devices
//! that they may read. Adding a device to monitoring is an import (`network_import`).

mod map;
mod request;
mod statements;

use super::reads::{answer, any_of, id_in, text_in, ProjectReads, Rows};
use super::{
    assert_can_change_map, assert_can_read_discovered_devices, auth_person_request, id_of_path,
    now_of,
};
use crate::infra_inventory::assert_server_product_is_on;
use crate::infra_jobs::discovered_device_age_out::DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS;
use crate::network_import::model::MAX_HOSTS_PER_IMPORT;
use crate::network_import::start::read_endpoint_ids;
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use map::{MapChange, ProjectMap};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::InteractionProps;
use request::{ListRequest, Show};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use statements::{Device, Scope};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Where the devices are kept.
const DEVICES: &str = "NetworkEndpoint";

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route("/network-discovered-device/list", post(list))
        .route("/network-discovered-device/ids", post(ids))
        .route(
            "/network-discovered-device/hide-from-map",
            post(hide_from_map),
        )
        .route("/network-discovered-device/show-on-map", post(show_on_map))
        .route(
            "/network-discovered-device/show-everything-on-map",
            post(show_everything_on_map),
        )
}

/// How many devices each choice of what to show has, for one search.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Counts {
    all: i64,
    not_monitored: i64,
    monitored: i64,
    hidden: i64,
}

impl Counts {
    fn of(&self, show: Show) -> i64 {
        match show {
            Show::All => self.all,
            Show::NotMonitored => self.not_monitored,
            Show::Monitored => self.monitored,
            Show::Hidden => self.hidden,
        }
    }
}

/// One page of the list (`DiscoveredDeviceListResponse`).
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct List {
    rows: Vec<Device>,
    /// How many devices all pages have.
    count: i64,
    counts: Counts,
    /// How many days a device stays once nothing sees it any more, 0 for ever.
    #[serde(skip_serializing_if = "Option::is_none")]
    retention_in_days: Option<i32>,
}

/// Every device that matches, by name: "Select all" (`DiscoveredDeviceIdsResponse`).
#[derive(Debug, Default, Serialize)]
struct Selection {
    /// In the list's order, as many as one action takes.
    devices: Vec<Selected>,
    /// How many match.
    count: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Selected {
    id: Uuid,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ip_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_monitored: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    monitored_device_id: Option<Uuid>,
}

impl From<Device> for Selected {
    fn from(device: Device) -> Self {
        let monitored = device.monitored_device;
        Self {
            id: device.id,
            name: device.name,
            ip_address: device.ip_address,
            is_monitored: monitored.is_some().then_some(true),
            monitored_device_id: monitored.map(|it| it.id),
        }
    }
}

fn failed(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("The discovered devices could not be read: {error}"))
}

async fn read_devices(
    pool: &PgPool,
    mut statement: QueryBuilder<Postgres>,
) -> Result<Vec<Device>, DomainError> {
    let rows = statement.build().fetch_all(pool).await.map_err(failed)?;
    let devices: Result<Vec<Device>, sqlx::Error> = rows.iter().map(Device::of).collect();
    devices.map_err(failed)
}

async fn read_counts(
    pool: &PgPool,
    scope: &Scope<'_>,
    asked: &ListRequest,
) -> Result<Counts, DomainError> {
    let mut statement = statements::counts(scope, asked);
    let row = statement.build().fetch_one(pool).await.map_err(failed)?;
    let count = |of: &str| row.try_get(of).map_err(failed);
    Ok(Counts {
        all: count("all")?,
        not_monitored: count("notMonitored")?,
        monitored: count("monitored")?,
        hidden: count("hidden")?,
    })
}

/// How long the project keeps a device nothing sees any more. Nothing is said of what is none of
/// the setting's choices.
async fn read_retention(pool: &PgPool, project: Uuid) -> Result<Option<i32>, DomainError> {
    let days: Option<i32> = sqlx::query_scalar(
        r#"SELECT "discoveredDeviceRetentionInDays" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let is_a_choice =
        |days: &i32| *days == 0 || DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS.contains(days);
    Ok(days.filter(is_a_choice))
}

/// Names the network devices and the sites the rows name, as far as the person may read them.
async fn add_names(reads: &ProjectReads, rows: &mut [Device]) -> Result<(), DomainError> {
    let mut devices = HashSet::new();
    let mut sites = HashSet::new();
    for row in rows.iter() {
        devices.insert(row.seen_on.id);
        devices.extend(row.monitored_device.as_ref().map(|device| device.id));
        sites.extend(row.site.as_ref().map(|site| site.id));
    }
    let (devices, sites) = tokio::try_join!(
        names_of(reads, "NetworkDevice", &devices),
        names_of(reads, "NetworkSite", &sites)
    )?;
    for row in rows {
        row.seen_on.name = devices.get(&row.seen_on.id).cloned();
        if let Some(device) = &mut row.monitored_device {
            device.name = devices.get(&device.id).cloned();
        }
        if let Some(site) = &mut row.site {
            site.name = sites.get(&site.id).cloned();
        }
    }
    Ok(())
}

async fn names_of(
    reads: &ProjectReads,
    table: &str,
    ids: &HashSet<Uuid>,
) -> Result<HashMap<Uuid, String>, DomainError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = json!({ "_id": any_of(ids.iter().map(Uuid::to_string)) });
    let named = Rows::of(query, json!({ "_id": true, "name": true }));
    let found = match reads.rows(table, named).await {
        // Whoever may read none of them sees the list without their names.
        Err(DomainError::NotAuthorized(_) | DomainError::PaymentRequired(_)) => Vec::new(),
        found => found?,
    };
    Ok(found
        .iter()
        .filter_map(|row| {
            let id = Uuid::parse_str(&id_in(row, "_id")?).ok()?;
            Some((id, text_in(row, "name")?))
        })
        .collect())
}

/// Who asks for the list, in which project, and what of it.
async fn read_request(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<(String, InteractionProps, ListRequest), DomainError> {
    let (project_id, props, asked) = auth_person_request(state, headers, qp, body, false).await?;
    let asked = ListRequest::read(&asked)?;
    assert_can_read_discovered_devices(&props)?;
    Ok((project_id, props, asked))
}

/// `POST /network-discovered-device/list`: one page of the list, and how many devices each choice
/// of what to show has.
async fn list(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) = read_request(&state, &headers, qp, &body).await?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(List::default());
    };
    let project = id_of_path(&project_id)?;
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let read = reads.ids(DEVICES).await?;
    let scope = Scope {
        project,
        now: now_of(&state),
        site: asked.site,
        ids: read.as_deref(),
    };
    let page = statements::page(&scope, &asked, asked.limit, asked.skip);
    let (counts, mut rows, retention_in_days) = tokio::try_join!(
        read_counts(pool, &scope, &asked),
        read_devices(pool, page),
        read_retention(pool, project)
    )?;
    add_names(&reads, &mut rows).await?;
    answer(List {
        rows,
        count: counts.of(asked.show),
        counts,
        retention_in_days,
    })
}

/// `POST /network-discovered-device/ids`: every device the list asked for has, on all its pages.
async fn ids(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) = read_request(&state, &headers, qp, &body).await?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Selection::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let read = reads.ids(DEVICES).await?;
    let scope = Scope {
        project: id_of_path(&project_id)?,
        now: now_of(&state),
        site: asked.site,
        ids: read.as_deref(),
    };
    let every_one = statements::page(&scope, &asked, MAX_HOSTS_PER_IMPORT as i64, 0);
    let (counts, devices) = tokio::try_join!(
        read_counts(pool, &scope, &asked),
        read_devices(pool, every_one)
    )?;
    answer(Selection {
        devices: devices.into_iter().map(Selected::from).collect(),
        count: counts.of(asked.show),
    })
}

/// `POST /network-discovered-device/hide-from-map`.
async fn hide_from_map(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    change_map(&state, &headers, qp, &body, true).await
}

/// `POST /network-discovered-device/show-on-map`.
async fn show_on_map(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    change_map(&state, &headers, qp, &body, false).await
}

/// Takes the devices a request names off the map, or puts them on it again.
async fn change_map(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
    is_hiding: bool,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) = auth_person_request(state, headers, qp, body, true).await?;
    assert_server_product_is_on(state, ProductKey::Network).await?;
    let ids = read_endpoint_ids(asked.get("endpointIds"))?;
    assert_can_read_discovered_devices(&props)?;
    assert_can_change_map(&props, is_hiding)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(MapChange::of(&ids, &[], &HashSet::new(), is_hiding));
    };
    let reads = ProjectReads::of_caller(state, pool, &project_id, &props).await?;
    let read = reads.ids_among(DEVICES, &ids).await?;
    let scope = Scope {
        project: id_of_path(&project_id)?,
        now: now_of(state),
        site: None,
        ids: Some(&read),
    };
    let devices = read_devices(pool, statements::devices(&scope)).await?;
    let map = ProjectMap::new(state, pool, scope.project, &props)?;
    let changed = if is_hiding {
        map.hide(&devices).await?
    } else {
        map.show(&devices).await?
    };
    answer(MapChange::of(&ids, &devices, &changed, is_hiding))
}

/// `POST /network-discovered-device/show-everything-on-map`: the map's "Show them".
async fn show_everything_on_map(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Network).await?;
    assert_can_change_map(&props, false)?;
    let changed = match state.store.pg_pool() {
        Some(pool) => {
            let map = ProjectMap::new(&state, pool, id_of_path(&project_id)?, &props)?;
            map.show_everything().await?
        }
        None => 0,
    };
    Ok(Json(json!({ "changed": changed })))
}
