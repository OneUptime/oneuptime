//! The project's probes that somebody picks one of: for what they set up - the network device it
//! polls, the vCenter or the storage array it collects, the database it reads - or to filter a
//! list of these by.
//!
//! Whoever reads such a record reads what its probe is called, and whoever may create or change
//! one may name a probe on it, whether or not they read the list of probes
//! ([`ou_db_pg::named_records`]). The role of a product does not read that list, which is no
//! product's: a team that blocks the role would lose the probes everywhere. So its picker asks
//! here, and learns what it shows: what the probes are called, and which of them are connected.

use super::*;
use crate::assert_reads_project_records;
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::{parent_access_rule, FindBy, RbacEngine, SortDirection};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use std::collections::BTreeSet;

const PROBES: &str = "Probe";

/// What a picker shows of a probe, besides its ID.
const SHOWN: [&str; 2] = ["name", "connectionStatus"];

/// What a probe works for that is set up on a route of its own: its table, and what the route asks
/// for of it. Whoever may add tables to Data Observability connects a database to it.
const SET_UP_ON_A_ROUTE: [(&str, DatabaseRequestType); 1] =
    [("DataAsset", DatabaseRequestType::Create)];

/// One way to a probe: a table whose records take one, what is done with a record, and the
/// permissions that let somebody do it with the probe.
type WayToAProbe = (
    &'static PgTableDescriptor,
    DatabaseRequestType,
    &'static [&'static str],
);

/// Every one there is: each record that somebody picks a probe for, but for one that belongs to a
/// probe - its owners - and what is set up on a route. An alert only says which probe opened it.
fn ways_to_a_probe() -> impl Iterator<Item = WayToAProbe> {
    let on_records = pg_tables()
        .iter()
        .filter(|table| parent_access_rule(table).is_none_or(|rule| rule.parent_table != PROBES))
        .flat_map(|table| {
            let relations = table.relations().iter();
            let picked = relations.filter(|relation| {
                relation.target_table == PROBES
                    && !(relation.create_permissions().is_empty()
                        && relation.update_permissions().is_empty())
            });
            picked.flat_map(move |relation| {
                [
                    (DatabaseRequestType::Read, relation.read_permissions()),
                    (DatabaseRequestType::Create, relation.create_permissions()),
                    (DatabaseRequestType::Update, relation.update_permissions()),
                ]
                .map(|(operation, permissions)| (table, operation, permissions))
            })
        });
    let on_routes = SET_UP_ON_A_ROUTE
        .iter()
        .filter_map(|(table, operation)| find_table(table).map(|table| (table, *operation)))
        .map(|(table, operation)| {
            let permissions = RbacEngine::table_permissions(table, operation);
            (table, operation, permissions)
        });
    on_records.chain(on_routes)
}

/// The permissions that lead the caller to a probe, of all that they may see or set up. A block
/// that takes one of these records away takes its permissions with it, and no others.
fn permissions_that_lead_to_a_probe(props: &InteractionProps) -> Vec<&'static str> {
    let permissions: BTreeSet<&'static str> = ways_to_a_probe()
        .filter(|(table, operation, _)| {
            let model = ModelPermissions::for_table(table);
            check_model_permissions(&model, props, *operation).is_ok()
        })
        .flat_map(|(_, _, permissions)| permissions.iter().copied())
        .collect();
    permissions.into_iter().collect()
}

/// A read of the probes the caller picks from; none when none is theirs to pick.
///
/// Who reads the list of probes picks from what it shows them, for a record of theirs names no
/// other. Everybody else picks by the permissions that lead them to one, from the probes that a
/// read by these would find: one limited to labels finds those that carry one of them. What a
/// block on reading probes takes away is taken away here too.
fn probes_to_pick_from(
    service: &PgService,
    probes: &'static PgTableDescriptor,
    project_id: &str,
    props: &InteractionProps,
) -> Option<FindBy> {
    let query = Map::from_iter([("projectId".to_string(), json!(project_id))]);
    if props.is_master_admin {
        return Some(FindBy::new(query, props.clone()));
    }
    let readers = probes.read_permissions();
    let held = RbacEngine::held_permissions_for(props, Some(project_id));
    if held.find_table_wide_block(readers).is_some() {
        return None;
    }
    if held.is_granted_any(readers, None) {
        return Some(FindBy::new(query, props.clone()));
    }
    let mut permissions = permissions_that_lead_to_a_probe(props);
    if held.matching_allow_rows(&permissions, None).is_empty() {
        return None;
    }
    // None of these is held, but a block on one may name labels.
    permissions.extend(readers);
    let mut find_by = FindBy::new(query, InteractionProps::root());
    find_by.narrowed_by = service.rbac().choice_of_grants(probes, props, &permissions);
    Some(find_by)
}

/// `POST /api/probe/probes-to-pick`: all of them, by name.
pub(super) async fn list_probes_to_pick(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_reads_project_records(&props, &project_id)?;
    let mut picked_from = Vec::new();
    // A store without PostgreSQL, which only tests have, has none to offer.
    if let Some(pool) = state.store.pg_pool() {
        let props = enrich_props_for_project(pool, &props, &project_id).await?;
        let probes = find_table(PROBES)
            .ok_or_else(|| DomainError::Internal("No table of probes is known.".to_string()))?;
        let service = pg_service_for_monitors(&state, pool);
        if let Some(mut find_by) = probes_to_pick_from(&service, probes, &project_id, &props) {
            find_by.select = Some(Map::from_iter(
                SHOWN.map(|column| (column.to_string(), Value::Bool(true))),
            ));
            let by_name = find_by.in_order_of(&[("name", SortDirection::Asc)]);
            let found = service.find_with(probes, by_name).await?.rows.into_iter();
            picked_from
                .extend(found.map(|probe| Value::Object(encode_row_for_wire(probes, probe))));
        }
    }
    let count = picked_from.len();
    Ok(Json(json!({
        "data": picked_from,
        "count": count,
        "skip": 0,
        "limit": count,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a probe works for, by the records that one is picked for: a new one is asked about
    /// without being added here, and is added to this list to say so.
    #[test]
    fn a_probe_is_picked_for_every_record_that_takes_one_but_its_owners() {
        let tables: BTreeSet<&str> = ways_to_a_probe()
            .map(|(table, _, _)| table.table_name)
            .collect();
        assert_eq!(
            tables.into_iter().collect::<Vec<_>>(),
            [
                "DataAsset",
                "DataStore",
                "Host",
                "HostConnectionTest",
                "MonitorProbe",
                "MonitorTest",
                "NetworkDevice",
                "NetworkDeviceDiagnostic",
                "NetworkDeviceDiscoveryScan",
                "NetworkSite",
                "OpenStackCloud",
                "OpenStackCloudCheck",
                "OpenStackCloudConnectionTest",
                "PacketCapture",
                "StorageArrayConnection",
                "StorageArrayConnectionTest",
                "VMwareVCenter",
                "VMwareVCenterConnectionTest",
                "XcpNgConnection",
                "XcpNgConnectionTest",
            ]
        );
    }
}
