//! Who acknowledged an incident, an alert or an episode, and when: kept on the record itself, so
//! that a list of thousands shows it, and finds those of one person, without reading a timeline
//! (#21627).
//!
//! The timeline is what says it. A record is acknowledged since the first of its last lines that
//! are all in a state that counts as that ([`is_acknowledged_among`]): moving on from there is no
//! new acknowledgement, and one that is open again has none. Whoever wrote that line acknowledged
//! it, or whoever created the record, where it was acknowledged from the start. A person who
//! resolves what nobody had acknowledged did both at once; where a monitor, an API key or a
//! workflow resolves it, nobody did.
//!
//! Whatever writes a line asks the timeline again in the same transaction
//! ([`AcknowledgementOfLines`]). The job that puts states right asks for all records
//! ([`put_acknowledgements_right`]): those from before the columns were there have it from its
//! first run, and so do those that a server of the version before writes during an upgrade.

use super::*;
use crate::rules::load_state_definitions_for_projects;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::writes_with_record::WritesWithRecord;
use sqlx::{AssertSqlSafe, PgConnection};
use std::collections::{BTreeSet, HashMap};

/// The states that count as acknowledged, and those of them that count as resolved.
#[derive(Debug, Clone, Default)]
struct CountingStates {
    acknowledged: Vec<Uuid>,
    resolved: Vec<Uuid>,
}

impl CountingStates {
    /// Has those of `states`, the whole list of a project, count too.
    fn and_of(mut self, states: &[StateDefinition]) -> Self {
        for state in states {
            let Ok(id) = Uuid::parse_str(&state.id) else {
                continue;
            };
            if is_acknowledged_among(states, &state.id) {
                self.acknowledged.push(id);
            }
            if is_resolved_among(states, &state.id) {
                self.resolved.push(id);
            }
        }
        self
    }
}

/// What the timelines of the records `$1` say, a row for each: since when it is acknowledged, and
/// by whom. `$2` are the states that count as acknowledged, `$3` those that count as resolved.
fn said_by_timelines(spec: TimelineSpec) -> String {
    let TimelineSpec {
        timeline_table,
        record_column,
        state_keys: [state_column, _],
        parent_table,
        ..
    } = spec;
    format!(
        r#"SELECT r."_id" AS record_id, line."at", line.user_id, line.actor_type
           FROM "{parent_table}" r
           LEFT JOIN LATERAL (
               SELECT COALESCE(l."startsAt", l."createdAt") AS "at", l.resolves,
                      CASE WHEN l.is_of_its_create THEN r."createdByUserId"
                           ELSE l."createdByUserId" END AS user_id,
                      CASE WHEN l.is_of_its_create THEN r."createdByActorType"
                           ELSE l."createdByActorType" END AS actor_type
               FROM (
                   SELECT t."startsAt", t."createdAt", t."createdByUserId", t."createdByActorType",
                          t."{state_column}" = ANY($3) AS resolves,
                          bool_and(t."{state_column}" = ANY($2)) OVER latest_first AS counts_since,
                          LEAD(t."_id") OVER latest_first IS NULL
                              AND t."createdByUserId" IS NULL
                              AND COALESCE(t."createdByActorType", 'System') = 'System'
                              AS is_of_its_create
                   FROM "{timeline_table}" t
                   WHERE t."{record_column}" = r."_id" AND t."deletedAt" IS NULL
                   WINDOW latest_first AS (
                       ORDER BY t."startsAt" DESC NULLS LAST, t."createdAt" DESC
                       ROWS UNBOUNDED PRECEDING)
               ) l
               WHERE l.counts_since
               ORDER BY l."startsAt" NULLS FIRST, l."createdAt"
               LIMIT 1
           ) line ON NOT line.resolves OR line.user_id IS NOT NULL
                     OR line.actor_type IN ('User', 'McpClient', 'MasterAdmin')
           WHERE r."_id" = ANY($1)"#
    )
}

/// That a record says something else than `said`, what its timeline does.
const SAYS_SOMETHING_ELSE: &str = r#"(record."acknowledgedAt", record."acknowledgedByUserId",
         record."acknowledgedByActorType")
        IS DISTINCT FROM (said."at", said.user_id, said.actor_type)"#;

/// Writes on each of `record_ids` who acknowledged it, and when, where it says something else than
/// its timeline does on `connection` now. Answers how many did.
async fn write_as_timelines_say(
    connection: &mut PgConnection,
    spec: TimelineSpec,
    states: &CountingStates,
    record_ids: &[Uuid],
) -> Result<u64, sqlx::Error> {
    let written = sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "{table}" AS record
           SET "acknowledgedAt" = said."at", "acknowledgedByUserId" = said.user_id,
               "acknowledgedByActorType" = said.actor_type
           FROM ({said}) AS said
           WHERE record."_id" = said.record_id AND {SAYS_SOMETHING_ELSE}"#,
        table = spec.parent_table,
        said = said_by_timelines(spec)
    )))
    .bind(record_ids)
    .bind(&states.acknowledged)
    .bind(&states.resolved)
    .execute(connection)
    .await?;
    Ok(written.rows_affected())
}

/// Writes on each of `record_ids`, whose lines were written on `connection`, who acknowledged it
/// by them. `states` are those of its project.
pub(super) async fn write_acknowledgements(
    connection: &mut PgConnection,
    spec: TimelineSpec,
    states: &[StateDefinition],
    record_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if spec.says_who_acknowledged {
        let states = CountingStates::default().and_of(states);
        write_as_timelines_say(connection, spec, &states, record_ids).await?;
    }
    Ok(())
}

/// What a write of lines makes of who acknowledged their records, written with it.
#[derive(Debug)]
pub(super) struct AcknowledgementOfLines {
    spec: TimelineSpec,
    states: CountingStates,
    /// The record of each line that is there already.
    record_of: HashMap<Uuid, Uuid>,
}

impl AcknowledgementOfLines {
    /// For a write of `lines`, each with its record, of the project `project_id`; none for records
    /// that nobody acknowledges.
    pub(super) async fn of(
        ctx: HookContext<'_>,
        spec: TimelineSpec,
        projects: impl IntoIterator<Item = String>,
        record_of: HashMap<Uuid, Uuid>,
    ) -> Result<Option<Arc<Self>>, DbError> {
        if !spec.says_who_acknowledged {
            return Ok(None);
        }
        let mut states = CountingStates::default();
        for project_id in projects {
            let of_project = project_states_for_table(ctx, spec.state_table, &project_id).await?;
            states = states.and_of(&of_project);
        }
        Ok(Some(Arc::new(Self {
            spec,
            states,
            record_of,
        })))
    }

    async fn write_for(
        &self,
        connection: &mut PgConnection,
        record_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let written = write_as_timelines_say(connection, self.spec, &self.states, record_ids).await;
        let table = Some(self.spec.parent_table);
        written
            .map(|_| ())
            .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, table))
    }
}

#[async_trait]
impl WritesWithRecord for AcknowledgementOfLines {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        line: &PgRow,
    ) -> Result<(), DbError> {
        let id = |column: &str| Uuid::parse_str(&id_of(line, column)).ok();
        // A new line is there whole.
        let record_id =
            id(self.spec.record_column).or_else(|| self.record_of.get(&id("_id")?).copied());
        match record_id {
            Some(record_id) => self.write_for(connection, &[record_id]).await,
            None => Ok(()),
        }
    }
}

#[async_trait]
impl ReadsWithDelete for AcknowledgementOfLines {
    async fn before(&self, _connection: &mut PgConnection) -> Result<(), DbError> {
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let records: BTreeSet<Uuid> = self.record_of.values().copied().collect();
        let records: Vec<Uuid> = records.into_iter().collect();
        self.write_for(connection, &records).await
    }
}

/// Writes on those of `records`, each with its project, that say something else than their
/// timeline who acknowledged them. One that somebody is changing is left: that write does it.
/// Answers how many it wrote.
pub(in crate::hooks) async fn put_acknowledgements_right(
    pool: &PgPool,
    spec: TimelineSpec,
    records: &[(Uuid, Uuid)],
) -> Result<u64, DbError> {
    if !spec.says_who_acknowledged || records.is_empty() {
        return Ok(0);
    }
    let table = spec.parent_table;
    let failed = |error: sqlx::Error| DbError::Database(error.to_string());
    let projects: BTreeSet<Uuid> = records.iter().map(|(_, project)| *project).collect();
    let projects: Vec<Uuid> = projects.into_iter().collect();
    let states = load_state_definitions_for_projects(pool, spec.state_table, &projects)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    let states = (states.values()).fold(CountingStates::default(), |counting, of_project| {
        counting.and_of(of_project)
    });
    let record_ids: Vec<Uuid> = records.iter().map(|(id, _)| *id).collect();
    let apart: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT record."_id"
           FROM ({said}) AS said
           JOIN "{table}" record ON record."_id" = said.record_id
           WHERE {SAYS_SOMETHING_ELSE}"#,
        said = said_by_timelines(spec)
    )))
    .bind(&record_ids)
    .bind(&states.acknowledged)
    .bind(&states.resolved)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    if apart.is_empty() {
        return Ok(0);
    }
    let mut transaction = pool.begin().await.map_err(failed)?;
    let held: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table}" WHERE "_id" = ANY($1)
           ORDER BY "_id" FOR NO KEY UPDATE SKIP LOCKED"#
    )))
    .bind(&apart)
    .fetch_all(&mut *transaction)
    .await
    .map_err(failed)?;
    // Asked again once they are held: what was written until then counts, too.
    let written = write_as_timelines_say(&mut transaction, spec, &states, &held)
        .await
        .map_err(failed)?;
    transaction.commit().await.map_err(failed)?;
    Ok(written)
}
