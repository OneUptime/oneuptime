//! Where the project's blocklist is enforced, as the Blocklist page and a case's Response Plan
//! read it (Node's `SecurityBlockAPI`, `9d77202ce4e`):
//!
//! - `POST /security-block/destinations`: every destination the project has, and what each can
//!   hold - the kinds of value it blocks, whether it quarantines files, whether it enforces on
//!   every machine and whether it challenges - and whether a kind of destination could not be
//!   listed, so the page cannot tell;
//! - `POST /security-block/for-values`: what a case's plan reads of the blocklist - what the
//!   project's destinations can hold, and the blocks in force on the values it names, with where
//!   each holds now.
//!
//! Both take the permission to read the blocklist; the blocks and where they hold are read as
//! the caller reads them.

use crate::caller::RequestHeaders;
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_block_destinations::{find_for_project, Holder};
use crate::security_data_hooks::security_block_rules::{value_key, Reach, VALUE_MAX_LENGTH};
use crate::state::PlatformDomainState;
use crate::unserved::{first_refusal, Check, Unserved};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DbError, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// The most values one read of the plan's blocks asks for (`SECURITY_BLOCK_FOR_VALUES_MAX`).
pub(crate) const FOR_VALUES_MAX: usize = 50;

/// How long a destination's read back counts as confirming what it holds
/// (`SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS`).
pub(crate) const CONFIRMATION_MAX_AGE_MINUTES: i64 = 10;

/// Who may ask, in Node's order and words; a server without the database to read it from says it
/// does not serve them.
pub(crate) static BLOCKLIST_READ: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityBlock",
            "Reading where the blocklist is enforced takes a role that can read the blocklist.",
        ),
    ],
    "Reading where the blocklist is enforced is not served by this OneUptime server yet.",
);

/// A holder as the plan reads it (`SecurityBlockHolder`).
fn holder_json(holder: &Holder) -> Map<String, Value> {
    let mut json = Map::new();
    json.insert("name".to_string(), json!(holder.name));
    json.insert("provider".to_string(), json!(holder.provider.as_str()));
    json.insert(
        "enforcesOnEveryMachine".to_string(),
        json!(holder.enforces_on_every_machine),
    );
    json.insert("blocks".to_string(), holder.blocks_json());
    json.insert(
        "quarantinesFiles".to_string(),
        json!(holder.quarantines_files),
    );
    json
}

/// The caller's project and props, once Node's checks pass; else the response to give.
async fn asked(
    state: &Arc<PlatformDomainState>,
    headers: &RequestHeaders,
    body: &Value,
) -> Result<(ou_db_pg::InteractionProps, Uuid, PgPool), Response> {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        BLOCKLIST_READ.checks,
        BLOCKLIST_READ.envelope,
        state,
        headers,
        &no_params,
        body,
    )
    .await
    {
        return Err(refused);
    }
    let props = headers
        .props()
        .map_err(IntoResponse::into_response)?
        .clone();
    let project = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok());
    match (state.store.pg_pool(), project) {
        (Some(pool), Some(project)) => Ok((props, project, pool.clone())),
        _ => Err(BLOCKLIST_READ
            .answer_with_state(state, headers, &no_params, body)
            .await),
    }
}

/// `POST /security-block/destinations`: `{ destinations: [{ key, name, provider,
/// enforcesOnEveryMachine, blocks, quarantinesFiles, canChallenge }], cannotTell }`.
pub(crate) async fn post_destinations(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (_props, project, pool) = match asked(&state, &headers, &body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    let service = dashboard_pg_service(&pool, &state);
    let found = find_for_project(&service, project).await;
    no_cache_json(json!({
        "destinations": found
            .destinations
            .iter()
            .map(|destination| {
                let holder = destination.holder();
                let mut json = holder_json(&holder);
                json.insert("key".to_string(), json!(destination.key));
                json.remove("connectionId");
                // Whether a challenge is held there as one.
                json.insert("canChallenge".to_string(), json!(destination.can_challenge));
                Value::Object(json)
            })
            .collect::<Vec<_>>(),
        // A kind of destination that could not be listed: the page cannot tell it has none.
        "cannotTell": !found.failed_providers.is_empty(),
    }))
}

/// The values a read of the plan's blocks asks about: text no longer than twice the longest
/// value, as blocks key it, each once, at most fifty.
fn asked_values(body: &Value) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for value in body
        .get("values")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let Some(text) = value
            .as_str()
            .filter(|text| text.encode_utf16().count() <= VALUE_MAX_LENGTH * 2)
        else {
            continue;
        };
        let key = value_key(text);
        if !key.is_empty() && !values.contains(&key) {
            values.push(key);
        }
    }
    values.truncate(FOR_VALUES_MAX);
    values
}

/// A row's time, as text or as a typed `{ "_type": "DateTime", "value": ... }`.
fn date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = match value? {
        Value::String(text) => text.as_str(),
        Value::Object(typed) => typed.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

fn text(row: &Map<String, Value>, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Whether a block is in force at `now`: active, and not past its end (`isSecurityBlockInForce`).
fn is_in_force(block: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    text(block, "state") == "Active"
        && block
            .get("expiresAt")
            .filter(|expires| !expires.is_null())
            .is_none_or(|expires| date(Some(expires)).is_some_and(|expires| expires > now))
}

async fn find(
    service: &PgService,
    table: &str,
    query: Map<String, Value>,
    select: &[&str],
    limit: usize,
    props: &ou_db_pg::InteractionProps,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let table =
        find_table(table).ok_or_else(|| DbError::Database(format!("Unknown table: {table}")))?;
    let select: Map<String, Value> = select
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    Ok(service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            u32::try_from(limit).unwrap_or(u32::MAX),
            props,
            false,
        )
        .await?
        .rows)
}

/// When each Applied row was last confirmed: its own, or its destination's read back, whichever
/// came later (`SecurityBlockEnforcementService.onFindSuccess`).
async fn destination_confirmations(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, DateTime<Utc>>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "enforcement"."_id", "confirmation"."confirmedAt"
           FROM "SecurityBlockEnforcement" AS "enforcement"
           INNER JOIN "SecurityBlockDestinationConfirmation" AS "confirmation"
             ON "confirmation"."projectId" = "enforcement"."projectId"
             AND "confirmation"."destinationKey" = "enforcement"."destinationKey"
           WHERE "enforcement"."_id" = ANY($1)
             AND "enforcement"."state" = 'Applied'
             AND "enforcement"."lastConfirmedAt" IS NOT NULL
             AND "confirmation"."confirmedAt" IS NOT NULL"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// `POST /security-block/for-values` with `{ values }`: `{ holders: [{ name, provider,
/// enforcesOnEveryMachine, blocks, quarantinesFiles, connectionId? }], blocks: [{ value, reach,
/// action, enforcedAt }], cannotTell }`.
pub(crate) async fn post_for_values(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (props, project, pool) = match asked(&state, &headers, &body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    let values = asked_values(&body);
    let service = dashboard_pg_service(&pool, &state);
    let found = find_for_project(&service, project).await;
    let blocks = if values.is_empty() {
        Vec::new()
    } else {
        let query: Map<String, Value> = [
            ("projectId".to_string(), json!(project.to_string())),
            ("state".to_string(), json!("Active")),
            (
                "value".to_string(),
                json!({ "_type": "Includes", "value": values }),
            ),
        ]
        .into_iter()
        .collect();
        match find(
            &service,
            "SecurityBlock",
            query,
            &["_id", "value", "reach", "action", "state", "expiresAt"],
            values.len() * 2,
            &props,
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => return map_db_error(error).into_response(),
        }
    };
    let now = Utc::now();
    let in_force: Vec<&Map<String, Value>> = blocks
        .iter()
        .filter(|block| block.get("_id").and_then(Value::as_str).is_some())
        .filter(|block| is_in_force(block, now))
        .collect();
    let block_ids: Vec<String> = in_force.iter().map(|block| text(block, "_id")).collect();
    let enforcements = if block_ids.is_empty() {
        Vec::new()
    } else {
        let query: Map<String, Value> = [
            ("projectId".to_string(), json!(project.to_string())),
            (
                "securityBlockId".to_string(),
                json!({ "_type": "Includes", "value": block_ids }),
            ),
        ]
        .into_iter()
        .collect();
        match find(
            &service,
            "SecurityBlockEnforcement",
            query,
            &[
                "_id",
                "securityBlockId",
                "destinationName",
                "state",
                "lastConfirmedAt",
            ],
            in_force.len() * 20,
            &props,
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => return map_db_error(error).into_response(),
        }
    };
    let ids: Vec<Uuid> = enforcements
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect();
    let confirmations = match destination_confirmations(&pool, &ids).await {
        Ok(confirmations) => confirmations,
        Err(error) => {
            return crate::PlatformError::Internal(format!(
                "Could not read where the blocks hold: {error}"
            ))
            .into_response()
        }
    };
    // Only where a destination holds it now: a block nothing holds is not done.
    let is_holding = |row: &Map<String, Value>| -> bool {
        if text(row, "state") != "Applied" {
            return false;
        }
        let own = date(row.get("lastConfirmedAt"));
        let of_destination = row
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .and_then(|id| confirmations.get(&id).copied())
            .filter(|_| own.is_some());
        let confirmed = match (own, of_destination) {
            (Some(own), Some(destination)) => Some(own.max(destination)),
            (own, _) => own,
        };
        confirmed.is_some_and(|at| now - at <= Duration::minutes(CONFIRMATION_MAX_AGE_MINUTES))
    };
    no_cache_json(json!({
        "holders": found
            .destinations
            .iter()
            .map(|destination| {
                let holder = destination.holder();
                let mut json = holder_json(&holder);
                // Which connection it is enforced through.
                if let Some(connection) = holder.connection_id {
                    json.insert("connectionId".to_string(), json!(connection.to_string()));
                }
                Value::Object(json)
            })
            .collect::<Vec<_>>(),
        "blocks": in_force
            .iter()
            .map(|block| {
                let id = text(block, "_id");
                let reach = Some(text(block, "reach"))
                    .filter(|reach| !reach.is_empty())
                    .unwrap_or_else(|| Reach::Edge.as_str().to_string());
                json!({
                    "value": text(block, "value"),
                    "reach": reach,
                    "action": text(block, "action"),
                    "enforcedAt": enforcements
                        .iter()
                        .filter(|row| text(row, "securityBlockId") == id && is_holding(row))
                        .map(|row| text(row, "destinationName"))
                        .collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>(),
        "cannotTell": !found.failed_providers.is_empty(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_values_asked_about_are_keyed_as_blocks_once_each_fifty_at_most() {
        let many: Vec<Value> = (0..60)
            .map(|last| json!(format!("198.51.100.{last}")))
            .collect();
        assert_eq!(asked_values(&json!({ "values": many })).len(), 50);
        assert_eq!(
            asked_values(
                &json!({ "values": [" 198.51.100.7 ", "198.51.100.7", 42, "", "Evil.Example"] })
            ),
            ["198.51.100.7", "evil.example"]
        );
        assert!(asked_values(&json!({ "values": "198.51.100.7" })).is_empty());
    }

    #[test]
    fn a_block_is_in_force_while_active_and_before_its_end() {
        let now = Utc::now();
        let block = |state: &str, expires: Value| {
            let mut row = Map::new();
            row.insert("state".to_string(), json!(state));
            row.insert("expiresAt".to_string(), expires);
            row
        };
        assert!(is_in_force(&block("Active", Value::Null), now));
        assert!(is_in_force(
            &block("Active", json!((now + Duration::hours(1)).to_rfc3339())),
            now
        ));
        assert!(!is_in_force(
            &block("Active", json!((now - Duration::hours(1)).to_rfc3339())),
            now
        ));
        assert!(!is_in_force(&block("Lifted", Value::Null), now));
    }
}
