//! The AI agents of a project, for Inventory > Fleet: each one whose resource the reader may read
//! (#22235).
//!
//! Neither table of AI agents has a list of its own in the API. Who may see an agent is who may
//! see its resource, and no permission on a table of agents says that: `ResourceAiAgent` holds the
//! agents of a dozen kinds of resource, and a block on one kind would take the others' away. So
//! each kind is read from its own table, as the reader may read it.

use super::ai_access_status::iso_ms;
use super::reads::{
    answer, any_of, id_in, table_called, text_in, ProjectReads, Rows, LIMIT_PER_PROJECT,
};
use super::{auth_person_request, now_of, parse_uuid};
use crate::state::CoreDomainState;
use crate::welcome_checklist::read_off_products;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use ou_db_pg::server_products::off_product_of_record_table;
use ou_db_pg::PgRow;
use ou_model_hooks::line_items::read_date;
use ou_model_hooks::resource_ai_access::{readiness, AiResourceType};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// The table of Kubernetes clusters, whose AI agents have a table of their own. It is also what
/// the answer calls that kind of resource, as an `AiResourceType` names the others.
const CLUSTERS: &str = "KubernetesCluster";

/// How many resources are looked for at a time.
const RESOURCES_AT_ONCE: usize = 1_000;

/// One answer: the agents by their ids, out of as many as one read takes.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Agents {
    agents: Vec<Agent>,
    /// What the next request says to go on from here, while there may be more.
    next_cursor: Option<String>,
}

/// An AI agent and its resource, named as the status of the resource's AI access names them
/// (`ProjectAiAgent`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    agent_id: String,
    resource_type: &'static str,
    resource_id: String,
    resource_name: String,
    is_online: bool,
    agent_version: Option<String>,
    last_alive_at: Option<String>,
}

/// The resource an agent is of.
struct Resource {
    kind: &'static str,
    table: &'static str,
    id: String,
}

impl Resource {
    /// None for a kind that this server does not know.
    fn of(agent: &PgRow) -> Option<Self> {
        if let Some(id) = id_in(agent, "kubernetesClusterId") {
            return Some(Self {
                kind: CLUSTERS,
                table: CLUSTERS,
                id,
            });
        }
        let kind = AiResourceType::from_name(agent.get("resourceType")?.as_str()?)?;
        Some(Self {
            kind: kind.name(),
            table: kind.table(),
            id: id_in(agent, "resourceId")?,
        })
    }
}

/// `POST /resource-ai-access/agents`.
pub(super) async fn list(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let cursor = asked_cursor(&asked)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Agents::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let stored = agents_after(&reads.of_server(), cursor.as_deref()).await?;
    // A full answer may be the last one: the next is then empty.
    let is_full = stored.len() == LIMIT_PER_PROJECT as usize;
    let next_cursor = stored
        .last()
        .filter(|_| is_full)
        .and_then(|last| id_in(last, "_id"));

    let mut wanted: HashMap<&str, Vec<String>> = HashMap::new();
    for resource in stored.iter().filter_map(Resource::of) {
        wanted.entry(resource.table).or_default().push(resource.id);
    }
    let off = read_off_products(&state).await;
    let mut names = HashMap::new();
    for (table, ids) in wanted {
        if off_product_of_record_table(table, |product| off.contains(&product)).is_none() {
            names.insert(table, names_among(&reads, table, &ids).await?);
        }
    }

    let now = now_of(&state);
    let agents = stored.iter().filter_map(|agent| {
        let resource = Resource::of(agent)?;
        let resource_name = names.get(resource.table)?.get(&resource.id)?.clone();
        let last_alive_at = read_date(agent.get("lastAliveAt"));
        let status = agent.get("connectionStatus").and_then(Value::as_str);
        Some(Agent {
            agent_id: id_in(agent, "_id")?,
            resource_type: resource.kind,
            resource_id: resource.id,
            resource_name,
            is_online: readiness::is_online(status, last_alive_at, now),
            agent_version: text_in(agent, "agentVersion"),
            last_alive_at: last_alive_at.map(iso_ms),
        })
    });
    answer(Agents {
        agents: agents.collect(),
        next_cursor,
    })
}

/// Where the answer starts: after the agent that the one before it ended with, or with the first.
fn asked_cursor(asked: &Map<String, Value>) -> Result<Option<String>, DomainError> {
    match asked.get("cursor") {
        None | Some(Value::Null) => Ok(None),
        Some(cursor) => {
            parse_uuid(cursor.as_str().unwrap_or_default(), "Invalid cursor.").map(Some)
        }
    }
}

/// The project's agents after `cursor`, of both tables, by their ids. The server reads them:
/// whether the reader may see one is asked of its resource.
async fn agents_after(
    server: &ProjectReads,
    cursor: Option<&str>,
) -> Result<Vec<PgRow>, DomainError> {
    let after = match cursor {
        Some(id) => json!({ "_id": { "_type": "GreaterThan", "value": id } }),
        None => json!({}),
    };
    let page = |resource: &[&str]| {
        let columns = ["_id", "connectionStatus", "agentVersion", "lastAliveAt"];
        let select: Map<String, Value> = columns
            .iter()
            .chain(resource)
            .map(|column| (column.to_string(), json!(true)))
            .collect();
        Rows {
            sort: json!({ "_id": "ASC" }),
            ..Rows::of(after.clone(), select.into())
        }
    };
    let mut agents = server
        .rows("ResourceAiAgent", page(&["resourceType", "resourceId"]))
        .await?;
    let of_clusters = page(&["kubernetesClusterId"]);
    agents.extend(server.rows("KubernetesAiAgent", of_clusters).await?);
    agents.sort_by_cached_key(|agent| id_in(agent, "_id"));
    agents.truncate(LIMIT_PER_PROJECT as usize);
    Ok(agents)
}

/// The names of those of `ids` in `table` that the reader may read, by id: none of a kind that is
/// kept from them. An archived resource is out of service, and its agent no part of the fleet.
async fn names_among(
    reads: &ProjectReads,
    table: &str,
    ids: &[String],
) -> Result<HashMap<String, String>, DomainError> {
    let is_archivable = table_called(table)?.find_column("isArchived").is_some();
    let mut names = HashMap::new();
    for some in ids.chunks(RESOURCES_AT_ONCE) {
        let mut query = json!({ "_id": any_of(some.iter().cloned()) });
        if is_archivable {
            query["isArchived"] = json!(false);
        }
        let select = json!({ "_id": true, "name": true });
        let rows = match reads.rows(table, Rows::of(query, select)).await {
            Ok(rows) => rows,
            Err(DomainError::NotAuthorized(_)) => return Ok(HashMap::new()),
            Err(error) => return Err(error),
        };
        names.extend(
            rows.iter()
                .filter_map(|row| Some((id_in(row, "_id")?, text_in(row, "name")?))),
        );
    }
    Ok(names)
}
