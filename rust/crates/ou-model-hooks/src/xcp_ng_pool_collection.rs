//! How an XCP-ng pool is read, as a person switches it (`XcpNgPoolService.getCollectionChanges`):
//! by the agent, or by a probe through a connection that can read this pool, as far as OneUptime
//! knows. A pool switched to anything else is read by nothing.

use crate::discovered_names::normalize_pool_identifier;
use crate::feed::{columns, text_of};
use crate::service_references::table_named;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, DbError, HookContext, InteractionProps, ModelHooks, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};

const AGENT: &str = "Agent";
const PROBE: &str = "Probe";
const CONNECTION_KEYS: [&str; 2] = ["xcpNgConnectionId", "xcpNgConnection"];

fn refused(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// The hooks of `XcpNgPool` that check how a pool is read.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct XcpNgPoolCollectionHooks;

#[async_trait]
impl ModelHooks for XcpNgPoolCollectionHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        let method = match data.get("collectionMethod") {
            None => None,
            Some(written) => Some(
                [AGENT, PROBE]
                    .into_iter()
                    .find(|method| written == method)
                    .ok_or_else(|| refused("Collection method must be one of Agent, Probe."))?,
            ),
        };
        let is_connection_written = relation_id::is_present(data, &CONNECTION_KEYS);
        if method.is_none() && !is_connection_written {
            return Ok(OnUpdate::new(update_by));
        }
        let connection =
            relation_id::read_into_id_column(data, &CONNECTION_KEYS, "XCP-ng Connection")?;
        let select = columns(&["poolIdentifier", "collectionMethod", "xcpNgConnectionId"]);
        let pools = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for pool in &pools {
            let method = method.or_else(|| text_of(pool, "collectionMethod"));
            if method != Some(PROBE) {
                continue;
            }
            let connection = if is_connection_written {
                connection.clone()
            } else {
                pool.get("xcpNgConnectionId").and_then(relation_id::read)
            };
            let connection = connection.ok_or_else(|| {
                refused("A pool a probe reads names the XCP-ng connection it is read through: pick one, or connect its Xen Orchestra first.")
            })?;
            check_can_read(ctx, &connection, pool).await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Refuses a connection that does not read `pool` (`assertConnectionCanReadPool`): an XAPI
/// connection reads the one pool of its master, a Xen Orchestra those it last reported. One that
/// has read nothing yet is taken at its word.
async fn check_can_read(
    ctx: HookContext<'_>,
    connection: &str,
    pool: &PgRow,
) -> Result<(), DbError> {
    let query = Map::from_iter([("_id".to_string(), json!(connection))]);
    let select = columns(&["connectionType", "xapiPoolId", "collectionSummary"]);
    let table = table_named("XcpNgConnection")?;
    let root = InteractionProps::root();
    let found = ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, &root, false)
        .await?;
    let connection = found.rows.first().ok_or_else(|| {
        refused("XCP-ng connection not found. Pick one of this project's connections.")
    })?;
    let pool = normalize_pool_identifier(text_of(pool, "poolIdentifier").unwrap_or_default());
    let (reads, problem) = if text_of(connection, "connectionType") == Some("Xapi") {
        (
            vec![text_of(connection, "xapiPoolId").unwrap_or_default()],
            "This XAPI connection reads another pool. Pick the connection of this pool's master, or connect it.",
        )
    } else {
        (
            reported_pools(connection.get("collectionSummary")),
            "This Xen Orchestra does not report this pool. Pick the connection of the Xen Orchestra that manages it.",
        )
    };
    let reads: Vec<String> = reads
        .into_iter()
        .map(normalize_pool_identifier)
        .filter(|identifier| !identifier.is_empty())
        .collect();
    if reads.is_empty() || pool.is_empty() || reads.contains(&pool) {
        return Ok(());
    }
    Err(refused(problem))
}

fn reported_pools(summary: Option<&Value>) -> Vec<&str> {
    let pools = summary
        .and_then(|summary| summary.get("pools"))
        .and_then(Value::as_array);
    pools
        .into_iter()
        .flatten()
        .filter_map(|pool| pool.get("poolId").and_then(Value::as_str))
        .collect()
}
