//! "Link to a Meraki appliance" on a network device's Traffic page: the appliances the device
//! can be linked to, the link, and its end (Node's `NetworkControllerApplianceLink`, issue
//! #5762).
//!
//! Every step is the person's own: the device is one they may read, the appliances are those
//! whose traffic they may read, and the link is the appliance's serial number written on the
//! device by their own update, for whoever may change a device's serial number. The traffic
//! already stored for the appliance is then filed under the device, so that the device's page
//! and the network's say the same of it at once and not only from the next read on.

use super::{auth_project_request, now_of, rbac};
use crate::cloud_cost_reports::routes::domain_error;
use crate::infra_inventory::assert_server_product_is_on;
use crate::network_controller::appliances::{
    file_under, find_other_holder, linkable_since, return_to_project, Among, DeviceIdentity,
    LinkableAppliances, ReportedAppliance, LINKABLE_DAYS,
};
use crate::network_controller::store::{ProjectTraffic, USAGE_TABLE};
use crate::shown_image_access::extract_row_uuid;
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_db_pg::metadata::find_table;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::table_permission::check_columns_update;
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_model_hooks::js;
use ou_schema_ir::{find_ch_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

const DEVICE: &str = "NetworkDevice";
const CONNECTION: &str = "NetworkControllerConnection";
/// What a link writes: OneUptime alone fills it in, for a person who may change it.
const SERIAL: &str = "serialNumber";
/// The connections a project's appliances are named by, at most.
const MAX_CONNECTIONS: usize = 100;
/// The longest serial number and search taken.
const MAX_SERIAL_LENGTH: usize = 64;
const MAX_SEARCH_LENGTH: usize = 100;
const DEVICE_NOT_FOUND: &str = "Network device not found";

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route("/network-traffic/usage-appliances", post(usage_appliances))
        .route("/network-traffic/link-appliance", post(link_appliance))
        .route("/network-traffic/unlink-appliance", post(unlink_appliance))
}

fn read_device_id(payload: &Map<String, Value>) -> Result<Uuid, DomainError> {
    payload
        .get("networkDeviceId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DomainError::BadData("networkDeviceId is not a valid ID".to_string()))
}

/// A serial number as Meraki prints one, letters, digits and "-", in upper case
/// (`readApplianceSerial`).
fn read_serial(payload: &Map<String, Value>) -> Result<String, DomainError> {
    payload
        .get("deviceSerial")
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|serial| {
            (1..=MAX_SERIAL_LENGTH).contains(&serial.len())
                && serial
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        .map(str::to_ascii_uppercase)
        .ok_or_else(|| DomainError::BadData("deviceSerial is not a serial number".to_string()))
}

/// A search on one line, cut at its longest (`readSearch`).
fn read_search(payload: &Map<String, Value>) -> Result<String, DomainError> {
    let text = match payload.get("search") {
        None | Some(Value::Null) => return Ok(String::new()),
        Some(Value::String(text)) => text,
        Some(_) => return Err(DomainError::BadData("search must be text".to_string())),
    };
    let on_one_line: String = text.chars().filter(|ch| !ch.is_control()).collect();
    Ok(js::trim(js::slice(&on_one_line, MAX_SEARCH_LENGTH)).to_string())
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name).ok_or_else(|| DomainError::Internal(format!("No table {name} is known.")))
}

/// Somebody who asks about the appliances of their project.
struct Asker<'a> {
    state: &'a CoreDomainState,
    pool: &'a PgPool,
    records: Arc<PgService>,
    project: Uuid,
    project_id: String,
    props: InteractionProps,
    now: DateTime<Utc>,
}

impl<'a> Asker<'a> {
    async fn of(
        state: &'a CoreDomainState,
        project_id: String,
        props: &InteractionProps,
    ) -> Result<Self, DomainError> {
        let pool = state.store.pg_pool().ok_or_else(|| {
            DomainError::ServiceUnavailable(
                "Linking a network device to a Meraki appliance needs the database.".to_string(),
            )
        })?;
        Ok(Self {
            state,
            pool,
            records: rbac::pg_service_for(state, pool),
            project: Uuid::parse_str(&project_id)
                .map_err(|_| DomainError::BadData("Invalid tenantId".to_string()))?,
            props: rbac::enriched_props(pool, props, &project_id).await?,
            project_id,
            now: now_of(state),
        })
    }

    fn traffic(&self) -> Result<ProjectTraffic<'a>, DomainError> {
        let client = self.state.clickhouse.as_deref().ok_or_else(|| {
            DomainError::ServiceUnavailable(
                "Linking a network device to a Meraki appliance needs ClickHouse.".to_string(),
            )
        })?;
        Ok(ProjectTraffic {
            client,
            cluster: &self.state.config.clickhouse_cluster,
            project_id: self.project,
        })
    }

    async fn device(&self, id: Uuid) -> Result<DeviceIdentity, DomainError> {
        DeviceIdentity::read(self.pool, self.project, id)
            .await
            .map_err(|err| {
                DomainError::Internal(format!("The network device could not be read: {err}"))
            })?
            .ok_or_else(|| DomainError::NotFound(DEVICE_NOT_FOUND.to_string()))
    }

    /// The device `id`, which has to be one the person may read.
    async fn readable_device(&self, id: Uuid) -> Result<DeviceIdentity, DomainError> {
        rbac::assert_caller_may_read_row(
            self.state,
            DEVICE,
            &id.to_string(),
            &self.project_id,
            &self.props,
            DEVICE_NOT_FOUND,
        )
        .await?;
        self.device(id).await
    }

    /// The device `id`, whose serial number has to be the person's to change: asked before they
    /// are told anything of an appliance.
    async fn device_to_change(&self, id: Uuid) -> Result<DeviceIdentity, DomainError> {
        rbac::assert_caller_may_update_row(
            self.state,
            DEVICE,
            &id.to_string(),
            &self.project_id,
            &self.props,
            DEVICE_NOT_FOUND,
            "You do not have permission to edit this network device.",
        )
        .await?;
        check_columns_update(table(DEVICE)?, &[SERIAL], &self.props)?;
        self.device(id).await
    }

    /// The names of the project's records of `table_name` the person may read, by id: of `ids`,
    /// or of all of them without any. None where they may read no such record.
    async fn names(
        &self,
        table_name: &str,
        ids: Option<&[Uuid]>,
    ) -> Result<HashMap<Uuid, String>, DomainError> {
        let mut query = Map::from_iter([("projectId".to_string(), json!(self.project_id))]);
        let limit = match ids {
            Some([]) => return Ok(HashMap::new()),
            Some(ids) => {
                let one_of = json!({ "_type": "Includes", "value": ids });
                query.insert("_id".to_string(), one_of);
                ids.len()
            }
            None => MAX_CONNECTIONS,
        };
        let select = Map::from_iter(["_id", "name"].map(|name| (name.to_string(), json!(true))));
        let found = self
            .records
            .find_by(
                table(table_name)?,
                query,
                Some(&select),
                None,
                0,
                u32::try_from(limit).unwrap_or(u32::MAX),
                &self.props,
                false,
            )
            .await;
        let rows = match found {
            Ok(found) => found.rows,
            Err(DbError::NotAuthorized(_)) => return Ok(HashMap::new()),
            Err(other) => return Err(other.into()),
        };
        Ok(rows
            .iter()
            .filter_map(|row| {
                let id = Uuid::parse_str(&extract_row_uuid(row.get("_id"))?).ok()?;
                let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
                Some((id, name.to_string()))
            })
            .collect())
    }

    /// The appliances the project's connections reported lately, of those whose traffic the
    /// person may read: the project's own for who reads the whole project, else those that are
    /// devices they may read.
    async fn appliances(&self, among: Among<'_>) -> Result<Vec<ReportedAppliance>, DomainError> {
        let table = find_ch_table(USAGE_TABLE)
            .ok_or_else(|| DomainError::Internal(format!("No table {USAGE_TABLE} is known.")))?;
        let resources = Arc::new(PgResourceScopeStore::new(self.pool.clone()));
        let readable = ReadScopes::new(resources)
            .filter_of(&self.props, table)
            .await
            .map_err(domain_error)?;
        self.traffic()?
            .appliances(among, &readable, linkable_since(self.now))
            .await
            .map_err(|err| domain_error(err.into()))
    }

    /// Why an appliance the device `owner` is already is no other's: that device, named to who
    /// may read it.
    async fn taken_by(&self, owner: Uuid) -> DomainError {
        let name = match self.names(DEVICE, Some(&[owner])).await {
            Ok(mut names) => names.remove(&owner),
            Err(error) => return error,
        };
        DomainError::BadData(format!(
            "This appliance is linked to {} already. Unlink it there first.",
            name.as_deref().unwrap_or("another device")
        ))
    }

    /// Writes the serial number of the device `id`, or takes it off, by the person's own update
    /// (`serialNumberWrite`): held to their permissions, with the audit log's entry of it.
    async fn write_serial(&self, id: Uuid, serial: Option<&str>) -> Result<(), DomainError> {
        let table = table(DEVICE)?;
        let mut update = UpdateBy::by_id(id, PgRow::new(), self.props.clone());
        update
            .server_set_columns
            .insert(SERIAL.to_string(), json!(serial));
        update.audit_log_include_columns = vec![SERIAL.to_string()];
        if self.records.update_by(table, update).await? == 0 {
            let refusal = self
                .records
                .get_unwritten_by_id_error(table, id, &self.props, DatabaseRequestType::Update)
                .await;
            return Err(refusal.into());
        }
        Ok(())
    }
}

/// `POST /network-traffic/usage-appliances`: the appliances a device can be linked to, the
/// likely ones first (`listAppliances`).
async fn usage_appliances(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<LinkableAppliances>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let device_id = read_device_id(&payload)?;
    let search = read_search(&payload)?;
    let asker = Asker::of(&state, project_id, &props).await?;
    let device = asker.readable_device(device_id).await?;
    let connections = asker.names(CONNECTION, None).await?;
    if connections.is_empty() {
        return Ok(Json(LinkableAppliances::default()));
    }
    let reported = asker.appliances(Among::All).await?;
    let list = LinkableAppliances::rank(reported, &device, asker.project, &connections, &search);
    let names = asker.names(DEVICE, Some(&list.linked_devices())).await?;
    Ok(Json(list.with_device_names(&names)))
}

/// `POST /network-traffic/link-appliance`: the device is the appliance of this serial number
/// from now on, when it is no other's (`link`).
async fn link_appliance(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Network).await?;
    let device_id = read_device_id(&payload)?;
    let serial = read_serial(&payload)?;
    let asker = Asker::of(&state, project_id, &props).await?;
    let device = asker.device_to_change(device_id).await?;
    let reported = asker.appliances(Among::Serial(&serial)).await?;
    let Some(appliance) = reported.into_iter().next() else {
        return Err(DomainError::BadData(format!(
            "No Meraki connection of this project reported an appliance with serial number {serial} in the last {LINKABLE_DAYS} days."
        )));
    };
    // One appliance is one device: another device that is it already says so.
    let filed_under = appliance.device_id(asker.project);
    if let Some(owner) = filed_under.filter(|owner| *owner != device_id) {
        return Err(asker.taken_by(owner).await);
    }
    let holder = find_other_holder(asker.pool, asker.project, device_id, &serial)
        .await
        .map_err(|err| {
            DomainError::Internal(format!("The appliance's device could not be read: {err}"))
        })?;
    if let Some(holder) = holder {
        return Err(asker.taken_by(holder).await);
    }
    match device.serial {
        Some(own) if own != serial => {
            return Err(DomainError::BadData(format!(
                "This device has the serial number {own} already. A device is one appliance: unlink it first."
            )));
        }
        Some(_) => {}
        None => asker.write_serial(device_id, Some(&serial)).await?,
    }
    let filed = file_under(
        asker.pool,
        asker.traffic()?,
        device_id,
        &appliance,
        asker.now,
    )
    .await;
    let is_refiled = filed.unwrap_or_else(|err| {
        tracing::error!(
            "Network device {device_id}: the stored traffic of appliance {serial} could not be filed under it now; the connection's next read files it: {err}"
        );
        false
    });
    Ok(Json(
        json!({ "deviceSerial": serial, "isRefiled": is_refiled }),
    ))
}

/// `POST /network-traffic/unlink-appliance`: the device is no longer the appliance its serial
/// number says it is (`unlink`).
async fn unlink_appliance(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Network).await?;
    let device_id = read_device_id(&payload)?;
    let asker = Asker::of(&state, project_id, &props).await?;
    let device = asker.device_to_change(device_id).await?;
    let Some(serial) = device.serial else {
        return Err(DomainError::BadData(
            "This device is not linked to a Meraki appliance by its serial number.".to_string(),
        ));
    };
    asker.write_serial(device_id, None).await?;
    let returned = match asker.traffic() {
        Ok(traffic) => return_to_project(traffic, device_id, &serial, asker.now).await,
        Err(err) => Err(err.to_string()),
    };
    let is_refiled = returned.unwrap_or_else(|err| {
        tracing::error!(
            "Network device {device_id}: the traffic of appliance {serial} could not be returned to the network's page: {err}"
        );
        false
    });
    Ok(Json(
        json!({ "deviceSerial": serial, "isRefiled": is_refiled }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    // `NetworkControllerApplianceLink.test.ts` of the request's types.
    #[test]
    fn a_request_names_a_device_and_a_serial_number_as_meraki_prints_it() -> Result<(), DomainError>
    {
        let id = Uuid::from_u128(0x4000_0000_0000_4000_8000_0000_0000_0002);
        assert_eq!(read_device_id(&body(json!({ "networkDeviceId": id })))?, id);
        for wrong in [
            json!({}),
            json!({ "networkDeviceId": 4 }),
            json!({ "networkDeviceId": "router" }),
        ] {
            let refused = read_device_id(&body(wrong)).map_err(|err| err.to_string());
            assert_eq!(
                refused,
                Err("networkDeviceId is not a valid ID".to_string())
            );
        }

        let serial = |value: Value| {
            read_serial(&body(json!({ "deviceSerial": value }))).map_err(|err| err.to_string())
        };
        assert_eq!(
            serial(json!(" q2pn-lds0-0012 ")),
            Ok("Q2PN-LDS0-0012".to_string())
        );
        assert_eq!(serial(json!("q".repeat(64))), Ok("Q".repeat(64)));
        for wrong in [
            json!(null),
            json!(12),
            json!(""),
            json!("  "),
            json!("Q2 PN"),
            json!("Q2PN_1"),
            json!("Ж2PN"),
            json!("q".repeat(65)),
        ] {
            assert_eq!(
                serial(wrong.clone()),
                Err("deviceSerial is not a serial number".to_string()),
                "{wrong}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_search_is_text_on_one_line_cut_at_its_longest() {
        let search = |value: Value| {
            read_search(&body(json!({ "search": value }))).map_err(|err| err.to_string())
        };
        assert_eq!(search(json!(null)), Ok(String::new()));
        assert_eq!(read_search(&Map::new()).ok(), Some(String::new()));
        assert_eq!(
            search(json!("  Leeds\u{0}\n\u{85} MX ")),
            Ok("Leeds MX".to_string())
        );
        assert_eq!(search(json!("x".repeat(300))), Ok("x".repeat(100)));
        assert_eq!(search(json!(5)), Err("search must be text".to_string()));
    }
}
