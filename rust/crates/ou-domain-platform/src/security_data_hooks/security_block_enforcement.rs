//! `SecurityBlockEnforcement`'s read hook (`SecurityBlockEnforcementService.onFindSuccess`): a block
//! a destination holds was last confirmed when it was itself, or when the whole destination was,
//! whichever came later.

use super::common::{date_of, date_text, id_of, SecurityDataHookDeps};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, HookContext, ModelHooks, OnFind, PgRow};
use serde_json::json;
use std::collections::HashMap;
use uuid::Uuid;

/// Model hooks for `SecurityBlockEnforcement` (`SecurityBlockEnforcementService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityBlockEnforcementHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityBlockEnforcementHooks {
    /// The hooks, reaching `deps`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

/// The row's id and when it was confirmed itself, when the read asked for both.
fn confirmed(row: &PgRow) -> Option<(Uuid, DateTime<Utc>)> {
    let id = Uuid::parse_str(&id_of(row, "_id")?).ok()?;
    Some((id, date_of(row.get("lastConfirmedAt")?)?))
}

#[async_trait]
impl ModelHooks for SecurityBlockEnforcementHooks {
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        _on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(confirmed)
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() {
            return Ok(rows);
        }
        let pool = self.deps.postgres.as_ref().ok_or_else(|| {
            DbError::Database("the database is not reachable from this process".to_string())
        })?;
        let of_destinations: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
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
        .bind(&ids)
        .fetch_all(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        let of_destinations: HashMap<Uuid, DateTime<Utc>> = of_destinations.into_iter().collect();
        for row in &mut rows {
            let Some((id, own)) = confirmed(row) else {
                continue;
            };
            if let Some(at) = of_destinations.get(&id).filter(|at| **at > own) {
                row.insert("lastConfirmedAt".to_string(), json!(date_text(*at)));
            }
        }
        Ok(rows)
    }
}
