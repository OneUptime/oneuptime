//! The shared global probes a monitor can run on, as the probe pickers and **Settings > Probes**
//! list them (Node's `ProbeAPI`): read as OneUptime, the columns below only, for anyone signed
//! in. The probe table itself is read by a project's own members only.

use super::*;
use ou_base_api::page_asked;
use ou_base_api::wire_response::encode_row_for_wire;
use ou_config::js;
use ou_db_pg::{FindBy, PgRow};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::{keys_as_written, ObjectType};

/// What a list of the global probes can name, filter, search and sort by.
const COLUMNS: [&str; 14] = [
    "_id",
    "name",
    "description",
    "lastAlive",
    "iconFileId",
    "connectionStatus",
    "shouldAutoEnableProbeOnNewMonitors",
    "isGlobalProbe",
    "checksLateSince",
    "checksLastLateAt",
    "checksLastLateDueAt",
    "devicePollsLateSince",
    "devicePollsLastLateAt",
    "devicePollsLastLateDueAt",
];

/// What it can name besides.
const COLUMNS_TO_READ_ONLY: [&str; 2] = ["snmpTrapReceiver", "reportedVersion"];

/// What a list that names no column gives.
const USUAL_COLUMNS: [&str; 6] = [
    "name",
    "description",
    "lastAlive",
    "iconFileId",
    "connectionStatus",
    "shouldAutoEnableProbeOnNewMonitors",
];

/// The object a request's body holds under `part`, an empty one when it holds none.
fn object_under(body: &Map<String, Value>, part: &str) -> Map<String, Value> {
    let object = body.get(part).and_then(Value::as_object);
    object.cloned().unwrap_or_default()
}

/// Refuses a list `asked` (filtered, searched, sorted) by a column that is none of the above.
fn assert_listed_by(column: &str, asked: &str) -> Result<(), DomainError> {
    if COLUMNS.contains(&column) {
        return Ok(());
    }
    Err(DomainError::BadData(format!(
        "Global probes cannot be {asked} on {column}."
    )))
}

/// The filters a request asks for, held to the global probes.
fn filters_asked(body: &Map<String, Value>) -> Result<Map<String, Value>, DomainError> {
    let mut query = object_under(body, "query");
    for (key, filter) in &query {
        let kind = filter.get("_type").and_then(Value::as_str);
        // A search box's key is no column: what it reads are the columns it names.
        if kind.and_then(ObjectType::parse) == Some(ObjectType::MultiSearch) {
            let searched = filter.get("fields").and_then(Value::as_array);
            for column in searched.into_iter().flatten().map(js::value_to_string) {
                assert_listed_by(&column, "searched")?;
            }
        } else {
            assert_listed_by(key, "filtered")?;
        }
    }
    // Last, so that no request reads past them. A probe with a project is that project's own.
    query.insert("isGlobalProbe".to_string(), Value::Bool(true));
    query.insert("projectId".to_string(), json!({ "_type": "IsNull" }));
    Ok(query)
}

/// The columns a request asks for, of those it can name.
fn columns_asked(body: &Map<String, Value>) -> Map<String, Value> {
    let can_be_read =
        |column: &str| COLUMNS.contains(&column) || COLUMNS_TO_READ_ONLY.contains(&column);
    let asked = object_under(body, "select").into_iter();
    let columns: Map<String, Value> = asked
        .filter(|(column, is_asked)| can_be_read(column) && js::truthy(is_asked))
        .map(|(column, _)| (column, Value::Bool(true)))
        .collect();
    if columns.is_empty() {
        let usual = USUAL_COLUMNS.map(|column| (column.to_string(), Value::Bool(true)));
        return Map::from_iter(usual);
    }
    columns
}

/// The order a request asks for; none is the newest first.
fn order_asked(body: &Map<String, Value>) -> Result<Map<String, Value>, DomainError> {
    let order = object_under(body, "sort");
    for column in order.keys() {
        assert_listed_by(column, "sorted")?;
    }
    Ok(order)
}

/// A global probe as any project may read it: what its SNMP trap receiver reports is given
/// without what belongs to a project.
fn shared_probe(table: &'static PgTableDescriptor, mut probe: PgRow) -> Value {
    if let Some(report) = probe.remove("snmpTrapReceiver") {
        let shared = probe_valkey::sanitize_snmp_trap_receiver(Some(&report));
        if !shared.is_null() {
            probe.insert("snmpTrapReceiver".to_string(), shared);
        }
    }
    Value::Object(encode_row_for_wire(table, probe))
}

/// `POST /api/probe/global-probes`: a page of them, and how many there are in all.
pub(super) async fn list_global_probes(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let asked = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    assert_credentials_present(&props)?;

    let page = page_asked(&qp, &asked)?;
    let query = filters_asked(&asked)?;
    let order = order_asked(&asked)?;
    let (probes, count) = match state.store.pg_pool() {
        Some(pool) => {
            let table = find_table("Probe").ok_or_else(|| {
                DomainError::Internal("Probe table missing from schema.".to_string())
            })?;
            let root = InteractionProps::root();
            let mut find_by = FindBy::new(query.clone(), root.clone());
            find_by.select = Some(columns_asked(&asked));
            find_by.sort = Some(order);
            find_by.sort_keys = Some(keys_as_written(&body, &["sort"]));
            find_by.skip = page.skip;
            find_by.limit = page.limit;
            let service = pg_service_for_monitors(&state, pool);
            let (found, counted) = tokio::join!(
                service.find_with(table, find_by),
                service.count_by(table, query, None, &root, false),
            );
            let probes = found?.rows.into_iter();
            let probes: Vec<Value> = probes.map(|probe| shared_probe(table, probe)).collect();
            (probes, counted?.count)
        }
        None => {
            let probes = global_probes_in_memory(&state).await?;
            let count = probes.len() as u64;
            (probes, count)
        }
    };
    Ok(Json(json!({
        "data": probes,
        "count": count,
        "skip": page.skip,
        "limit": page.limit,
    })))
}

/// Every global probe of a store without PostgreSQL, which only tests have.
async fn global_probes_in_memory(state: &CoreDomainState) -> Result<Vec<Value>, DomainError> {
    let probes = state.store.list_probes().await?.into_iter();
    let global = probes.filter(|probe| probe.is_global_probe && probe.project_id.is_none());
    Ok(global
        .map(|probe| {
            json!({
                "_id": probe.id,
                "name": probe.name,
                "connectionStatus": probe.connection_status,
            })
        })
        .collect())
}
