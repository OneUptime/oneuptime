//! Records that the environment sets in part: the LLM provider that `GLOBAL_LLM_PROVIDER_*` set
//! up, and the global probes that register themselves. What it sets of them is written again each
//! time OneUptime, or the probe, starts. The rest is the administrators' to change.

use super::{SetByEnvironment, GLOBAL_PROBE, LLM_PROVIDER};
use ou_config::setup::GLOBAL_LLM_PROVIDER_ID;
use ou_db_pg::{relation_id, DbError, DeleteBy, HookContext, InteractionProps, PgRow, UpdateBy};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// The columns that the environment sets, by the id of their record.
pub type SetColumns = HashMap<Uuid, Vec<String>>;

/// Records of one table that the environment sets in part.
#[derive(Debug, Clone)]
pub struct SetRecords {
    by: SetByEnvironment,
    columns: SetColumns,
}

/// Whether a write by `props` is held to what the environment sets of these records. They belong
/// to no project, so only a master admin and OneUptime itself write to them, and OneUptime is
/// what writes the environment's settings.
pub fn is_held_to_the_environment(props: &InteractionProps) -> bool {
    props.is_master_admin && !props.is_root
}

impl SetRecords {
    /// The LLM provider of `GLOBAL_LLM_PROVIDER_*`, each of which sets one of these columns. It is
    /// there while they are set, under the one id.
    pub fn llm_provider() -> Self {
        let columns = [
            "name",
            "description",
            "llmType",
            "baseUrl",
            "modelName",
            "fastModelName",
            "apiKey",
        ];
        let id = Uuid::from_u128(GLOBAL_LLM_PROVIDER_ID);
        Self {
            by: LLM_PROVIDER,
            columns: HashMap::from([(id, columns.map(str::to_string).to_vec())]),
        }
    }

    /// The global probes that sent a name or a description of theirs when they last started
    /// (`register_global_probe`).
    pub async fn global_probes(pool: &PgPool) -> Result<Self, DbError> {
        let probes: Vec<(Uuid, Vec<String>)> = sqlx::query_as(
            r#"SELECT "_id", "setByItsEnvironment" FROM "Probe"
               WHERE "setByItsEnvironment" IS NOT NULL AND "deletedAt" IS NULL"#,
        )
        .fetch_all(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(Self {
            by: GLOBAL_PROBE,
            columns: probes.into_iter().collect(),
        })
    }

    /// What the environment sets of them, for their list in the Admin Dashboard.
    pub fn into_columns(self) -> SetColumns {
        self.columns
    }

    /// Refuses `update_by` when it names a column that the environment sets of a record it would
    /// reach.
    pub async fn refuse_update(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let names_one = |columns: &Vec<String>, data: &PgRow| {
            columns.iter().any(|column| data.contains_key(column))
        };
        if !self
            .columns
            .values()
            .any(|set| names_one(set, &update_by.data))
        {
            return Ok(());
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &ids_alone())
            .await?;
        if self.among(&rows).any(|set| names_one(set, &update_by.data)) {
            return Err(self.by.refusal());
        }
        Ok(())
    }

    /// Refuses `delete_by` when it would take one of them away.
    pub async fn refuse_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: &mut DeleteBy,
    ) -> Result<(), DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, delete_by, &ids_alone())
            .await?;
        if self.among(&rows).next().is_some() {
            return Err(self.by.refusal_to_delete());
        }
        Ok(())
    }

    /// What the environment sets of those of `rows` that it sets.
    fn among<'a>(&'a self, rows: &'a [PgRow]) -> impl Iterator<Item = &'a Vec<String>> {
        rows.iter()
            .filter_map(|row| relation_id::read(row.get("_id")?))
            .filter_map(|id| self.columns.get(&Uuid::parse_str(&id).ok()?))
    }
}

/// A select of a row's id, and nothing else of it.
fn ids_alone() -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), Value::Bool(true))])
}
