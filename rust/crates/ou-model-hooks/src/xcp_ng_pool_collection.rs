//! How an XCP-ng pool is read, as a person switches it (`XcpNgPoolService.getCollectionChanges`):
//! by the agent, or by a probe through a connection that can read this pool, as far as OneUptime
//! knows. A pool switched to anything else is read by nothing.
//!
//! Its Feed then says how it is read from now on (`writeCollectionChangedFeed`): whoever still
//! runs the agent for it reads there to stop it.

use crate::discovered_names::normalize_pool_identifier;
use crate::feed::{
    columns, create_feed_item, find_by_id, text_of, FeedItem, FeedTable, BLUE_500, YELLOW_500,
};
use crate::owner_feeds::{actor_of, id_of};
use crate::service_references::table_named;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, DbError, HookContext, InteractionProps, ModelHooks, OnUpdate, PgRow,
    PgService, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// A pool's feed.
const XCP_NG_POOL_FEED: FeedTable = FeedTable {
    table: "XcpNgPoolFeed",
    record_column: "xcpNgPoolId",
    event_type_column: "xcpNgPoolFeedEventType",
};

const AGENT: &str = "Agent";
const PROBE: &str = "Probe";
const CONNECTION_KEYS: [&str; 2] = ["xcpNgConnectionId", "xcpNgConnection"];

fn refused(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// The connection a probe reads `pool` through; none for a pool the agent reads.
fn read_through(pool: &PgRow) -> Option<String> {
    (text_of(pool, "collectionMethod") == Some(PROBE)).then(|| id_of(pool, "xcpNgConnectionId"))
}

/// What each pool of an update was read through before it ([`read_through`]), by the pool's id.
#[derive(Debug)]
struct ReadBefore(HashMap<String, Option<String>>);

/// The hooks of `XcpNgPool` that check how a pool is read, and tell of it.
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
        let before = pools
            .iter()
            .map(|pool| (id_of(pool, "_id"), read_through(pool)))
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ReadBefore(before)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(ReadBefore(before)) = on_update.carry_forward.get::<ReadBefore>() else {
            return Ok(());
        };
        let changed_by = actor_of(&on_update.update_by.props);
        for id in updated_ids {
            let id = id.to_string();
            let Some(before) = before.get(&id) else {
                continue;
            };
            let told =
                tell_how_it_is_read(ctx.service, &id, before.as_deref(), changed_by.clone()).await;
            if let Err(error) = told {
                tracing::error!("XcpNgPool: how {id} is read now was not told: {error}");
            }
        }
        Ok(())
    }
}

/// Says in the feed of the pool `id` how it is read from now on, when that is another way than
/// `before`, or through another connection (`writeCollectionChangedFeed`).
async fn tell_how_it_is_read(
    service: &PgService,
    id: &str,
    before: Option<&str>,
    changed_by: Option<String>,
) -> Result<(), DbError> {
    let select = ["projectId", "collectionMethod", "xcpNgConnectionId"];
    let Some(pool) = find_by_id(service, "XcpNgPool", id, &select).await? else {
        return Ok(());
    };
    let now = read_through(&pool);
    if now.as_deref() == before {
        return Ok(());
    }
    // The connection it is read through now, or was until now.
    let connection = match now.as_deref().or(before).filter(|id| !id.is_empty()) {
        Some(id) => find_by_id(service, "XcpNgConnection", id, &["name"]).await?,
        None => None,
    };
    let connection = connection
        .as_ref()
        .and_then(|connection| text_of(connection, "name"))
        .filter(|name| !name.is_empty())
        .map_or_else(
            || FeedMarkdown::as_markdown("its XCP-ng connection"),
            FeedMarkdown::code,
        );
    let (color, words) = if now.is_some() {
        (
            BLUE_500,
            [
                "🔌 Data collection changed. A probe now reads it through ",
                ", with nothing to install. Stop the XCP-ng Agent if it still runs for this pool: OneUptime leaves out what the agent sends for it from now on, and says so here once a day while it does.",
            ],
        )
    } else {
        (
            YELLOW_500,
            [
                "🔌 Data collection changed. Its data now comes from the XCP-ng Agent: what a probe reads of it through ",
                " is left out from now on.",
            ],
        )
    };
    let line = FeedMarkdown::template(&words, &[MarkdownArg::Markdown(&connection)]);
    let item = FeedItem {
        record_id: id.to_string(),
        project_id: id_of(&pool, "projectId"),
        event_type: "XcpNgPoolUpdated".to_string(),
        feed_info_in_markdown: line.into_string(),
        display_color: Some(color.to_string()),
        user_id: changed_by,
        ..FeedItem::default()
    };
    create_feed_item(service, XCP_NG_POOL_FEED, item).await;
    Ok(())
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
