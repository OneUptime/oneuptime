//! Records that leave an episode, because their place in it is deleted or they are themselves: the
//! episode counts them no more, and a record names the episode that it is still in, from the
//! transaction that deletes.

use super::episode_members::{count_episode_records, record_episode_pointer};
use super::*;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;

/// What the tables of a kind of episode are called, and the columns by which a member names its
/// episode and its record.
struct Names {
    episodes: &'static str,
    members: &'static str,
    records: &'static str,
    episode_column: &'static str,
    record_column: &'static str,
}

const fn names(is_incident: bool) -> Names {
    if is_incident {
        Names {
            episodes: "IncidentEpisode",
            members: "IncidentEpisodeMember",
            records: "Incident",
            episode_column: "incidentEpisodeId",
            record_column: "incidentId",
        }
    } else {
        Names {
            episodes: "AlertEpisode",
            members: "AlertEpisodeMember",
            records: "Alert",
            episode_column: "alertEpisodeId",
            record_column: "alertId",
        }
    }
}

fn database_error(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// Counts episodes again, with their titles and descriptions, in the transaction in which records
/// leave them.
#[derive(Debug)]
pub(crate) struct CountedWithout {
    is_incident: bool,
    /// The records that leave.
    records: Vec<Uuid>,
    /// Whether the records themselves are deleted, and so leave every episode they are in.
    are_deleted: bool,
    /// The project of each episode, and the episode.
    episodes: Mutex<BTreeSet<(Uuid, Uuid)>>,
    /// The columns of each episode that this changed.
    changed: Mutex<Vec<(Uuid, Vec<&'static str>)>>,
}

impl CountedWithout {
    /// Counts `episodes`, each with its project, which `records` leave.
    pub(super) fn members(
        is_incident: bool,
        records: Vec<Uuid>,
        episodes: BTreeSet<(Uuid, Uuid)>,
    ) -> Self {
        Self {
            is_incident,
            records,
            are_deleted: false,
            episodes: Mutex::new(episodes),
            changed: Mutex::default(),
        }
    }

    /// Counts the episodes of `records`, which are deleted.
    pub(crate) fn deleted(is_incident: bool, records: Vec<Uuid>) -> Self {
        Self {
            are_deleted: true,
            ..Self::members(is_incident, records, BTreeSet::new())
        }
    }

    /// The records that leave.
    pub(super) fn records(&self) -> &[Uuid] {
        &self.records
    }

    /// Tells the workflows of the episodes what changed of them, once it is committed, and answers
    /// the episodes.
    pub(crate) async fn tell(&self) -> Vec<WorkspaceRecord> {
        let changed = std::mem::take(&mut *self.changed.lock());
        for (episode, columns) in &changed {
            announce_update(names(self.is_incident).episodes, &[*episode], columns).await;
        }
        let kind = if self.is_incident {
            WorkspaceEventType::IncidentEpisode
        } else {
            WorkspaceEventType::AlertEpisode
        };
        let episodes = std::mem::take(&mut *self.episodes.lock());
        let mut told = Vec::with_capacity(episodes.len());
        for (project, episode) in episodes {
            told.push(WorkspaceRecord::new(
                project.to_string(),
                kind,
                episode.to_string(),
            ));
        }
        told
    }
}

#[async_trait]
impl ReadsWithDelete for CountedWithout {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let Names {
            episodes,
            members,
            records,
            episode_column,
            record_column,
        } = names(self.is_incident);
        // The episodes first, as a delete of one holds it before its members and its records.
        let held_episodes = format!(
            r#"SELECT e."_id"
               FROM "{episodes}" e
               WHERE e."_id" IN (SELECT m."{episode_column}"
                                 FROM "{members}" m
                                 WHERE m."{record_column}" = ANY($1))
               ORDER BY e."_id"
               FOR KEY SHARE OF e"#
        );
        // From here on no record joins an episode unseen: whoever adds one holds the record, too.
        let lock = if self.are_deleted {
            "UPDATE"
        } else {
            "NO KEY UPDATE"
        };
        let held_records = format!(
            r#"SELECT "_id" FROM "{records}" WHERE "_id" = ANY($1) ORDER BY "_id" FOR {lock}"#
        );
        for held in [held_episodes, held_records] {
            sqlx::query(sqlx::AssertSqlSafe(held))
                .bind(&self.records)
                .execute(&mut *connection)
                .await
                .map_err(database_error)?;
        }
        if !self.are_deleted {
            return Ok(());
        }
        let left: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT m."projectId", m."{episode_column}"
               FROM "{members}" m
               WHERE m."{record_column}" = ANY($1) AND m."deletedAt" IS NULL
               UNION
               SELECT r."projectId", r."{episode_column}"
               FROM "{records}" r
               WHERE r."_id" = ANY($1) AND r."{episode_column}" IS NOT NULL"#
        )))
        .bind(&self.records)
        .fetch_all(connection)
        .await
        .map_err(database_error)?;
        *self.episodes.lock() = left.into_iter().collect();
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let episodes = self.episodes.lock().clone();
        // In the order of their ids, so that no two deletes wait for each other.
        for (project, episode) in episodes {
            let counted =
                count_episode_records(connection, self.is_incident, (project, episode), false);
            let (_, columns) = counted.await.map_err(database_error)?;
            self.changed.lock().push((episode, columns));
        }
        Ok(())
    }
}

/// The updates that make each of `records` name the latest episode it is in without the members
/// `gone`, or none (Node's `onDeleteSuccess`), where it names another. Each writes only over the
/// episode that the record names now.
pub(super) async fn updates_to_latest_episode(
    pool: &PgPool,
    is_incident: bool,
    records: &[Uuid],
    gone: &[Uuid],
    caller: &InteractionProps,
) -> Result<Vec<(&'static PgTableDescriptor, UpdateBy)>, DbError> {
    let Names {
        members,
        records: table,
        episode_column,
        record_column,
        ..
    } = names(is_incident);
    let naming_another: Vec<(Uuid, Uuid, Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."_id", r."projectId", r."{episode_column}", latest."{episode_column}"
               FROM "{table}" r
               LEFT JOIN LATERAL (
                   SELECT m."{episode_column}"
                   FROM "{members}" m
                   WHERE m."{record_column}" = r."_id"
                     AND m."deletedAt" IS NULL
                     AND m."_id" <> ALL($2)
                   ORDER BY m."addedAt" DESC, m."createdAt" DESC
                   LIMIT 1
               ) latest ON TRUE
               WHERE r."_id" = ANY($1)
                 AND r."deletedAt" IS NULL
                 AND r."{episode_column}" IS DISTINCT FROM latest."{episode_column}"
               ORDER BY r."_id""#
        )))
        .bind(records)
        .bind(gone)
        .fetch_all(pool)
        .await
        .map_err(database_error)?;
    let mut updates = Vec::with_capacity(naming_another.len());
    for (record, project, named, latest) in naming_another {
        let pointer =
            record_episode_pointer(is_incident, &project.to_string(), record, latest, caller);
        updates.extend(pointer.map(|(table, mut update)| {
            let named = named.map_or_else(|| json!({ "_type": "IsNull" }), |named| json!(named));
            update.query.insert(episode_column.to_string(), named);
            (table, update)
        }));
    }
    Ok(updates)
}
