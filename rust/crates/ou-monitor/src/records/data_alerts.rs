//! What a data monitor finds out before it opens an alert (the first part of Node's
//! `DataAlertCause`): what the alert is about, who owns that, and what caused it.
//!
//! When a table is late, every table built from it is late too, and an alert for each would page
//! people for each of them. So the open alerts on what a table or a pipeline is built from are
//! looked for, up its lineage: on the tables, on the pipelines that write them, and on the data
//! stores they live in, up to [`MAX_STEPS_UP`] steps up. When somebody was paged for one of them,
//! the new alert starts acknowledged: nobody is paged twice for one problem. Tables found late
//! together open in the order of their lineage, so that the first alert is the one on what is
//! wrong. [`ou_model_hooks::data_alert_cause`] writes it all down once the alert exists.
//!
//! No alert is held back for any of this, and in doubt it pages: what cannot be read is logged,
//! and the alert opens like any other.

use super::series_pass::SeriesToOpen;
use super::*;
use crate::grouping::compute_series_fingerprint;
use ou_model_hooks::data_alert_cause::{
    table_key, DataAlertScope, DataAlertSubject, HandedOverDataAlert, DATA_TABLE_KEY,
};
use sqlx::AssertSqlSafe;

/// How far up a cause is looked for (`MAX_CAUSE_DEPTH`).
const MAX_STEPS_UP: usize = 5;

/// How many tables and pipelines upstream of what an alert is about are read
/// (`MAX_UPSTREAM_NODES`).
const MAX_UPSTREAM: usize = 500;

/// And upstream of all the tables that are found late together.
const MAX_UPSTREAM_OF_MANY: usize = 5_000;

/// How many people, and how many teams, an alert takes from what it is about
/// (`MAX_OWNERS_PER_ALERT`).
const MAX_OWNERS: i64 = 50;

/// The open alerts on what an alert's subject is built from, the earliest that somebody was
/// paged for first, and any other after them; and whether a rule of the project's may page for an
/// alert that has no on-call policy itself.
///
/// An alert that stands for many tables is one on each of them, and not on the rest of their data
/// store. One on a whole data store is a cause for what is in it when its monitor counts how often
/// tables are read, as "Table Health Stopped Reporting" does: then the data store is not read any
/// more. One on the size of all its tables, say, is no reason for one of them to be late.
const CAUSE: &str = r#"
SELECT cause."_id",
       EXISTS (SELECT 1 FROM "OnCallDutyPolicyExecutionLog" run
               WHERE run."triggeredByAlertId" = ANY (ARRAY(
                         SELECT caused."alertId" FROM "DataAlert" caused
                         WHERE caused."causeAlertId" = cause."_id" AND caused."deletedAt" IS NULL
                     ) || cause."_id")
                 AND run."status" <> 'Error' AND NOT run."isObserverPage"
                 AND run."deletedAt" IS NULL)
       OR EXISTS (SELECT 1 FROM "OnCallDutyPolicyExecutionLog" run
                  WHERE run."triggeredByAlertEpisodeId" = cause."alertEpisodeId"
                    AND run."status" <> 'Error' AND NOT run."isObserverPage"
                    AND run."deletedAt" IS NULL) AS "wasPaged",
       EXISTS (SELECT 1 FROM "AlertOnCallRule" rule
               WHERE rule."projectId" = $1 AND rule."isEnabled" AND rule."deletedAt" IS NULL)
           AS "hasRules"
FROM "DataAlert" data
JOIN "Alert" cause ON cause."_id" = data."alertId"
WHERE data."projectId" = $1 AND data."deletedAt" IS NULL
  AND cause."projectId" = $1 AND cause."deletedAt" IS NULL
  AND cause."currentAlertStateId" = ANY ($2)
  AND (data."dataAssetId" = ANY ($3)
       OR data."dataPipelineId" = ANY ($4)
       OR (data."dataStoreId" = ANY ($5) AND data."dataAssetId" IS NULL
           AND data."dataPipelineId" IS NULL
           AND CASE WHEN jsonb_typeof(cause."rolledUpSeriesFingerprints") = 'array'
                    THEN cause."rolledUpSeriesFingerprints" ?| $6
                    ELSE EXISTS (SELECT 1 FROM "Monitor" monitor
                                 WHERE monitor."_id" = cause."monitorId"
                                   AND jsonb_path_exists(monitor."monitorSteps",
                                       '$.**.aggegationType ? (@ == "Count")'))
                    END))
ORDER BY "wasPaged" DESC, cause."createdAt", cause."_id"
LIMIT 1"#;

/// What an alert opens with because of the data it is about; nothing for any other alert.
#[derive(Debug, Default)]
pub(super) struct DataAlertToOpen {
    handed_over: Option<HandedOverDataAlert>,
    owner_users: Vec<Uuid>,
    owner_teams: Vec<Uuid>,
    /// The acknowledged state, for an alert whose cause somebody was paged for.
    pub(super) starts_in: Option<String>,
}

impl DataAlertToOpen {
    /// What is handed over with the alert's create, `misc`, with what is to be written down of it
    /// and with its owners beside those the criteria name.
    pub(super) fn hand_over(&self, mut misc: Map<String, Value>) -> Map<String, Value> {
        if !self.owner_users.is_empty() || !self.owner_teams.is_empty() {
            for (key, owners) in [
                ("ownerUsers", &self.owner_users),
                ("ownerTeams", &self.owner_teams),
            ] {
                let named = items(misc.get(key)).to_vec();
                let all = merge_owner_ids(named, owners);
                misc.insert(key.to_string(), Value::Array(all));
            }
            misc.insert("notifyOwners".to_string(), Value::Bool(true));
        }
        if let Some(data_alert) = &self.handed_over {
            let additions = misc
                .entry("monitorCreateAdditions")
                .or_insert_with(|| json!({}));
            additions["dataAlert"] = data_alert.to_json();
        }
        misc
    }
}

/// An open alert on what another is built from.
struct OpenCause {
    id: Uuid,
    was_paged: bool,
    has_rules: bool,
}

/// What tables are built from, as far up as it was read.
#[derive(Debug, Default)]
struct Lineage {
    /// By table, the tables it is built from.
    built_from: HashMap<Uuid, Vec<Uuid>>,
    /// Every table: the ones it was read for, and those upstream of them.
    tables: HashSet<Uuid>,
    /// The pipelines that write them.
    pipelines: HashSet<Uuid>,
}

impl Lineage {
    /// Up from `tables`, until as many tables and pipelines as `most` were found.
    async fn up_from(
        pool: &PgPool,
        project_id: Uuid,
        tables: Vec<Uuid>,
        most: usize,
    ) -> Result<Self, sqlx::Error> {
        let mut lineage = Self {
            tables: tables.iter().copied().collect(),
            ..Self::default()
        };
        let most_edges = i64::try_from(most * 4).unwrap_or(i64::MAX);
        let mut next = tables;
        for _ in 0..MAX_STEPS_UP {
            if next.is_empty() || lineage.tables.len() + lineage.pipelines.len() >= most {
                break;
            }
            let edges: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
                r#"SELECT "downstreamDataAssetId", "upstreamDataAssetId", "dataPipelineId"
                   FROM "DataAssetLineage"
                   WHERE "projectId" = $1 AND "downstreamDataAssetId" = ANY ($2)
                     AND "deletedAt" IS NULL
                   LIMIT $3"#,
            )
            .bind(project_id)
            .bind(&next)
            .bind(most_edges)
            .fetch_all(pool)
            .await?;
            next = Vec::new();
            for (table, upstream, pipeline) in edges {
                lineage.pipelines.extend(pipeline);
                let Some(upstream) = upstream else {
                    continue;
                };
                lineage.built_from.entry(table).or_default().push(upstream);
                if lineage.tables.insert(upstream) {
                    next.push(upstream);
                }
            }
        }
        Ok(lineage)
    }

    /// The place of each table when everything comes after what it is built from, and otherwise
    /// in the order of `tables`.
    fn places(&self, tables: &[Uuid]) -> HashMap<Uuid, usize> {
        let mut places = HashMap::new();
        let mut seen = HashSet::new();
        for table in tables {
            if !seen.insert(*table) {
                continue;
            }
            // The tables on the way up from it, each with how many of its own were looked at.
            let mut way = vec![(*table, 0)];
            while let Some((table, looked_at)) = way.last_mut() {
                let table = *table;
                let upstream = self
                    .built_from
                    .get(&table)
                    .and_then(|from| from.get(*looked_at));
                *looked_at += 1;
                match upstream {
                    Some(upstream) if seen.insert(*upstream) => way.push((*upstream, 0)),
                    Some(_) => {}
                    None => {
                        places.insert(table, places.len());
                        way.pop();
                    }
                }
            }
        }
        places
    }
}

/// What an alert of a monitor with this scope is about; `None` when that is not in the project
/// (any more).
async fn subject_of(
    pool: &PgPool,
    project_id: Uuid,
    scope: &DataAlertScope,
    series_labels: Option<&Map<String, Value>>,
) -> Result<Option<HandedOverDataAlert>, sqlx::Error> {
    let mut data_alert = HandedOverDataAlert::default();
    if let Some(pipeline) = scope.pipeline_id {
        data_alert.subject.pipeline_id = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataPipeline"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(pipeline)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    } else if let Some(check) = scope.check_id {
        let table: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "dataAssetId", "dataStoreId" FROM "DataCheck"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(check)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        if let Some((table, store)) = table {
            data_alert.subject.asset_id = Some(table);
            data_alert.subject.store_id = store;
        }
    } else if let Some(key) = series_labels
        .and_then(table_key)
        .or(scope.table_key.as_deref())
    {
        let table: Option<(Uuid, Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "_id", "dataStoreId", "lateAt" FROM "DataAsset"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "assetKey" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(scope.store_id)
        .bind(key)
        .fetch_optional(pool)
        .await?;
        if let Some((table, store, late_at)) = table {
            data_alert.subject.asset_id = Some(table);
            data_alert.subject.store_id = Some(store);
            data_alert.detected_after_in_seconds = late_at
                .filter(|_| scope.measures_lateness)
                .and_then(|late_at| i32::try_from((Utc::now() - late_at).num_seconds()).ok())
                .filter(|seconds| *seconds > 0);
        }
    } else {
        data_alert.subject.store_id = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataStore"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(scope.store_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    }
    Ok((data_alert.subject != DataAlertSubject::default()).then_some(data_alert))
}

/// Who owns what an alert is about: its pipeline's owners or its table's, or the data store's when
/// the table has none.
async fn owners_of(
    pool: &PgPool,
    project_id: Uuid,
    subject: &DataAlertSubject,
) -> Result<(Vec<Uuid>, Vec<Uuid>), sqlx::Error> {
    for (owned, id) in [
        ("DataPipeline", subject.pipeline_id),
        ("DataAsset", subject.asset_id),
        ("DataStore", subject.store_id),
    ] {
        let Some(id) = id else {
            continue;
        };
        let read = |kind: &str| {
            let (column, owned_column) = (kind.to_lowercase(), owned.replacen('D', "d", 1));
            sqlx::query_scalar::<_, Uuid>(AssertSqlSafe(format!(
                r#"SELECT "{column}Id" FROM "{owned}Owner{kind}"
                   WHERE "{owned_column}Id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   ORDER BY "createdAt", "_id" LIMIT {MAX_OWNERS}"#
            )))
            .bind(id)
            .bind(project_id)
            .fetch_all(pool)
        };
        let owners = (read("User").await?, read("Team").await?);
        if !owners.0.is_empty() || !owners.1.is_empty() {
            return Ok(owners);
        }
    }
    Ok(Default::default())
}

/// The open alert that causes one about `subject`, if any. One on a whole data store is a cause
/// and never a consequence.
async fn open_cause(
    pool: &PgPool,
    project_id: Uuid,
    subject: &DataAlertSubject,
    states: &ProjectStates,
) -> Result<Option<OpenCause>, sqlx::Error> {
    let from = if let Some(table) = subject.asset_id {
        vec![table]
    } else if let Some(pipeline) = subject.pipeline_id {
        sqlx::query_scalar(
            r#"SELECT DISTINCT "upstreamDataAssetId" FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "dataPipelineId" = $2
                 AND "upstreamDataAssetId" IS NOT NULL AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(pipeline)
        .bind(i64::try_from(MAX_UPSTREAM).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await?
    } else {
        return Ok(None);
    };
    let Lineage {
        tables, pipelines, ..
    } = Lineage::up_from(pool, project_id, from, MAX_UPSTREAM).await?;
    let tables: Vec<Uuid> = tables.into_iter().collect();
    let places: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "dataStoreId", "assetKey" FROM "DataAsset"
           WHERE "_id" = ANY ($1) AND "projectId" = $2"#,
    )
    .bind(&tables)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut stores: Vec<Uuid> = places.iter().map(|(store, _)| *store).collect();
    stores.sort_unstable();
    stores.dedup();
    let series: Vec<String> = places.into_iter().map(|(_, key)| series_of(&key)).collect();
    let is_upstream = |table: &Uuid| subject.asset_id != Some(*table);
    let tables: Vec<Uuid> = tables.into_iter().filter(is_upstream).collect();
    let writes = |pipeline: &Uuid| subject.pipeline_id != Some(*pipeline);
    let pipelines: Vec<Uuid> = pipelines.into_iter().filter(writes).collect();
    let unresolved: Vec<Uuid> = states
        .unresolved
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let cause = sqlx::query(CAUSE)
        .bind(project_id)
        .bind(&unresolved)
        .bind(&tables)
        .bind(&pipelines)
        .bind(&stores)
        .bind(&series)
        .fetch_optional(pool)
        .await?;
    cause
        .map(|cause| {
            Ok(OpenCause {
                id: cause.try_get("_id")?,
                was_paged: cause.try_get("wasPaged")?,
                has_rules: cause.try_get("hasRules")?,
            })
        })
        .transpose()
}

/// The fingerprint of a table's series, in a monitor that opens an alert for each table.
fn series_of(key: &str) -> String {
    compute_series_fingerprint(&Map::from_iter([(DATA_TABLE_KEY.to_string(), json!(key))]))
}

impl MonitorRecords {
    /// What an alert `opening` opens for a series has to do with the data it is about; `pages`
    /// says whether it has an on-call policy.
    pub(super) async fn data_alert_to_open(
        &self,
        opening: &Opening<'_>,
        series_labels: Option<&Map<String, Value>>,
        pages: bool,
    ) -> DataAlertToOpen {
        let steps = opening.resources.monitor_steps();
        let Some(scope) = steps.and_then(DataAlertScope::of_steps) else {
            return DataAlertToOpen::default();
        };
        let (pool, project_id) = (&self.pool, opening.project_id);
        let not_read = |what: &str, error: &dyn std::fmt::Display| {
            tracing::error!(
                %project_id,
                monitor_id = %opening.monitor_id,
                "Could not read {what} of a data alert, which opens without it: {error}"
            );
        };
        let mut data_alert = match subject_of(pool, project_id, &scope, series_labels).await {
            Ok(Some(data_alert)) => data_alert,
            Ok(None) => return DataAlertToOpen::default(),
            Err(error) => {
                not_read("the subject", &error);
                return DataAlertToOpen::default();
            }
        };
        let owners = owners_of(pool, project_id, &data_alert.subject).await;
        let (owner_users, owner_teams) = owners.unwrap_or_else(|error| {
            not_read("the owners", &error);
            Default::default()
        });
        let mut starts_in = None;
        match self.open_cause(project_id, &data_alert.subject).await {
            Ok(Some((cause, acknowledged))) => {
                data_alert.cause_alert_id = Some(cause.id);
                // Nobody was paged for the cause, and somebody may be for this one.
                data_alert.is_paged_itself = !cause.was_paged && (pages || cause.has_rules);
                starts_in = (!data_alert.is_paged_itself).then_some(acknowledged);
            }
            Ok(None) => {}
            Err(error) => not_read("the cause", &error),
        }
        DataAlertToOpen {
            handed_over: Some(data_alert),
            owner_users,
            owner_teams,
            starts_in,
        }
    }

    /// The open cause of an alert about `subject`, and the state an alert starts in when that is
    /// known already; none in a project whose alerts have no such state.
    async fn open_cause(
        &self,
        project_id: Uuid,
        subject: &DataAlertSubject,
    ) -> Result<Option<(OpenCause, String)>, RecordsError> {
        let states = read_project_states(&self.pool, RecordKind::Alert, project_id).await?;
        let Some(acknowledged) = states.acknowledged.clone() else {
            return Ok(None);
        };
        let cause = open_cause(&self.pool, project_id, subject, &states).await?;
        Ok(cause.map(|cause| (cause, acknowledged)))
    }

    /// The series of a data store's monitor, each table after the ones it is built from; `None`
    /// for any other monitor.
    pub(crate) async fn in_order_of_lineage<'a>(
        &self,
        project_id: Uuid,
        steps: &Value,
        series: &[SeriesToOpen<'a>],
    ) -> Option<Vec<SeriesToOpen<'a>>> {
        let scope = DataAlertScope::of_steps(steps).filter(DataAlertScope::is_of_a_store)?;
        let key_of = |one: &SeriesToOpen<'a>| one.labels.and_then(table_key);
        let keys: Vec<&str> = series.iter().filter_map(key_of).collect();
        let read = async {
            let ids: HashMap<String, Uuid> = sqlx::query_as::<_, (String, Uuid)>(
                r#"SELECT "assetKey", "_id" FROM "DataAsset"
                   WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "assetKey" = ANY ($3)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(scope.store_id)
            .bind(&keys)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .collect();
            let tables: Vec<Uuid> = keys
                .iter()
                .filter_map(|key| ids.get(*key).copied())
                .collect();
            let lineage =
                Lineage::up_from(&self.pool, project_id, tables.clone(), MAX_UPSTREAM_OF_MANY);
            Ok::<_, sqlx::Error>((ids, lineage.await?.places(&tables)))
        };
        let (ids, places) = match read.await {
            Ok(read) => read,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    "Could not read what tables are built from, so their alerts open in any order: {error}"
                );
                return None;
            }
        };
        let place_of = |one: &SeriesToOpen<'a>| {
            let place = key_of(one).and_then(|key| places.get(ids.get(key)?));
            place.copied().unwrap_or(usize::MAX)
        };
        let mut ordered = series.to_vec();
        ordered.sort_by_key(place_of);
        Some(ordered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lineage(edges: &[(Uuid, Uuid)]) -> Lineage {
        let mut lineage = Lineage::default();
        for (table, upstream) in edges {
            let from = lineage.built_from.entry(*table).or_default();
            from.push(*upstream);
        }
        lineage
    }

    /// The tables in their new order, by their place in `tables`.
    fn ordered(edges: &[(usize, usize)], tables: &[usize]) -> Vec<usize> {
        let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        let edges: Vec<(Uuid, Uuid)> = edges.iter().map(|(a, b)| (ids[*a], ids[*b])).collect();
        let listed: Vec<Uuid> = tables.iter().map(|table| ids[*table]).collect();
        let places = lineage(&edges).places(&listed);
        let mut ordered = tables.to_vec();
        ordered.sort_by_key(|table| places[&ids[*table]]);
        ordered
    }

    #[test]
    fn a_table_comes_after_what_it_is_built_from() {
        // 3 is built from 2, 2 from 1, 1 from 0; 5 stands alone.
        let chain = [(3, 2), (2, 1), (1, 0)];
        assert_eq!(ordered(&chain, &[3, 5, 2, 0, 1]), [0, 1, 2, 3, 5]);
        // Also when one between them is not among those found late.
        assert_eq!(ordered(&chain, &[3, 5, 0]), [0, 3, 5]);
        // One built from two others, and two that are built from each other.
        assert_eq!(ordered(&[(0, 4), (0, 2)], &[0, 2, 4]), [4, 2, 0]);
        assert_eq!(ordered(&[(0, 1), (1, 0), (2, 0)], &[2, 0, 1]), [1, 0, 2]);
        // Tables that have nothing to do with each other stay as they are.
        assert_eq!(ordered(&[], &[2, 0, 1]), [2, 0, 1]);
    }

    #[test]
    fn a_data_alert_is_handed_over_beside_what_else_a_monitor_adds() {
        let [store, named, owner, team] = [(); 4].map(|()| Uuid::new_v4());
        let to_open = DataAlertToOpen {
            handed_over: Some(HandedOverDataAlert {
                subject: DataAlertSubject {
                    store_id: Some(store),
                    ..DataAlertSubject::default()
                },
                ..HandedOverDataAlert::default()
            }),
            owner_users: vec![named, owner],
            owner_teams: vec![team],
            ..DataAlertToOpen::default()
        };
        let data_alert = json!({
            "dataAssetId": null, "dataPipelineId": null, "dataStoreId": store,
            "causeAlertId": null,
        });
        let id = |id: Uuid| json!({ "_type": "ObjectID", "value": id.to_string() });
        let all_owners = |additions: Value| {
            json!({
                "ownerUsers": [id(named), id(owner)],
                "ownerTeams": [id(team)],
                "notifyOwners": true,
                "monitorCreateAdditions": additions,
            })
        };
        assert_eq!(
            json!(to_open.hand_over(Map::new())),
            all_owners(json!({ "dataAlert": data_alert }))
        );
        // Whoever the criteria name owns the alert once.
        let others = Map::from_iter([
            ("ownerUsers".to_string(), json!([id(named)])),
            ("ownerTeams".to_string(), json!([])),
            ("notifyOwners".to_string(), json!(true)),
            (
                "monitorCreateAdditions".to_string(),
                json!({ "openStackRules": {} }),
            ),
        ]);
        assert_eq!(
            json!(to_open.hand_over(others)),
            all_owners(json!({ "openStackRules": {}, "dataAlert": data_alert }))
        );
        // Every other alert's owners stay as they are.
        assert!(DataAlertToOpen::default().hand_over(Map::new()).is_empty());
    }
}
