//! What kept the telemetry of a deleted resource from somebody, for as long as it is kept.
//!
//! Who reads the telemetry of a service, a host or a monitor depends on the resource. A block with
//! labels keeps it from somebody while the resource carries one of them, and OneUptime AI leaves it
//! out of what it reads for everyone while an owner or a label sets the resource apart
//! ([`crate::read_audience`]). The telemetry is kept longer than the resource, whose labels and
//! owners go with its row. So the delete writes them down in the same statement
//! ([`crate::query::compile_delete`]): a row of `ou_deleted_resources` for each resource that had
//! an owner or carried a label, and one of `ou_deleted_resource_labels` for each label (#18735).
//!
//! The announcements of a status page outlive it too, and so do their templates. They carry no
//! labels but those of the pages they are on, and what says that they are on one goes with the page.
//! So the delete of a page writes its labels down for each of them, under the announcement's own id:
//! whoever a label of the page kept an announcement from does not read it now.
//!
//! This only keeps things from people. What a label or an owner lets somebody read ends with the
//! resource. A label that is deleted counts no more, as on a resource that is still there. The rows
//! go with their project, and once no telemetry of the resource can be left and the announcement is
//! gone ([`forget_old`]).

use crate::labelled_references::LabelJoin;
use crate::metadata::{OwnerTableRegistry, ParentListRule};
use crate::props::DbError;
use crate::query::{quote_ident, CompiledSql, ParamBinder, SqlParam};
use crate::rbac::labelled_parent_list;
use crate::service::bind_sqlx_params;
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Telemetry is kept for 3,650 days at most, and some of it arrives late.
const KEPT_DAYS: i32 = 3_680;

/// The kinds that send no telemetry, and that OneUptime keeps measurements of itself: the history
/// of an SLO, the costs of a cloud account, and the readings of a data store, of the tables in it
/// and of a pipeline.
const MEASURED_BY_ONEUPTIME: [&str; 5] = [
    "ServiceLevelObjective",
    "CloudAccount",
    "DataStore",
    "DataAsset",
    "DataPipeline",
];

/// Whether telemetry is kept of the resources in `table`.
pub fn has_telemetry(table: &str) -> bool {
    MEASURED_BY_ONEUPTIME.contains(&table)
        || OwnerTableRegistry::get(table).is_some_and(|kind| kind.can_own_telemetry)
}

/// The models whose rows are on a list of records and carry the labels of those: a status page's
/// announcements and their templates. Each with the list, and where the records' labels are.
fn listed() -> impl Iterator<Item = (&'static PgTableDescriptor, ParentListRule, LabelJoin)> {
    pg_tables()
        .iter()
        .filter_map(|model| labelled_parent_list(model).map(|(list, labels)| (model, list, labels)))
}

/// What a delete writes down, as two SELECTs over `gone`: the rows it deletes, each with its `id`
/// and its `project`.
struct Noted {
    /// The labels (`label`), each with the `id` it is kept under. It goes by the name `carried`.
    carried: String,
    /// The rows of `ou_deleted_resources` that have them, in the order of its columns.
    resources: String,
}

/// `delete`, a DELETE of rows of `table` under the name `t0`, that also writes down what limited
/// who reads the telemetry of each, or the records that were on a list of them. It tells how many
/// rows it deleted, as before.
pub(crate) fn noting(
    table: &PgTableDescriptor,
    delete: CompiledSql,
) -> Result<CompiledSql, DbError> {
    let CompiledSql { sql, mut params } = delete;
    let noted = match table.tenant_column {
        Some(_) if has_telemetry(table.table_name) => Some(of_resources(table, &mut params)?),
        Some(_) => of_listed(table, &mut params)?,
        None => None,
    };
    let (Some(Noted { carried, resources }), Some(project)) = (noted, table.tenant_column) else {
        return Ok(CompiledSql {
            sql: format!(r#"{sql} RETURNING t0."_id""#),
            params,
        });
    };
    let sql = format!(
        r#"WITH gone AS (
             {sql} RETURNING t0."_id" AS "id", t0.{project} AS "project"
           ), carried AS (
             {carried}
           ), resources AS (
             INSERT INTO "ou_deleted_resources" ("resource_id", "project_id", "kind", "was_owned")
             {resources}
             ON CONFLICT DO NOTHING
           ), labels AS (
             INSERT INTO "ou_deleted_resource_labels" ("resource_id", "label_id")
             SELECT "id", "label" FROM carried
             ON CONFLICT DO NOTHING
           )
           SELECT gone."id" AS "_id" FROM gone"#,
        project = quote_ident(project)?,
    );
    Ok(CompiledSql { sql, params })
}

/// Of each record that is on one of the records deleted from `table`, the labels this one carried.
/// `None` when no model lists records of `table`.
fn of_listed(
    table: &PgTableDescriptor,
    params: &mut Vec<SqlParam>,
) -> Result<Option<Noted>, DbError> {
    let mut carried = Vec::new();
    for (model, list, labels) in
        listed().filter(|(_, list, _)| list.parent_table == table.table_name)
    {
        params.push(SqlParam::Text(model.table_name.to_string()));
        carried.push(format!(
            r#"SELECT l.{} AS "id", gone."project", ${}::text AS "kind", j.{} AS "label"
                 FROM gone JOIN {} l ON l.{} = gone."id" JOIN {} j ON j.{} = gone."id""#,
            quote_ident(&list.child_fk)?,
            params.len(),
            quote_ident(&labels.target_fk)?,
            quote_ident(&list.join_table)?,
            quote_ident(&list.parent_fk)?,
            quote_ident(&labels.join_table)?,
            quote_ident(&labels.source_fk)?
        ));
    }
    Ok((!carried.is_empty()).then(|| Noted {
        carried: carried.join(" UNION ALL "),
        resources: r#"SELECT "id", "project", "kind", FALSE FROM carried"#.to_string(),
    }))
}

/// Of each resource deleted from `table`, the labels it carried and whether it had an owner.
fn of_resources(table: &PgTableDescriptor, params: &mut Vec<SqlParam>) -> Result<Noted, DbError> {
    let carried = match LabelJoin::of(table) {
        Some(labels) => format!(
            r#"SELECT gone."id", j.{} AS "label" FROM gone JOIN {} j ON j.{} = gone."id""#,
            quote_ident(&labels.target_fk)?,
            quote_ident(&labels.join_table)?,
            quote_ident(&labels.source_fk)?
        ),
        None => r#"SELECT gone."id", NULL::uuid AS "label" FROM gone WHERE FALSE"#.to_string(),
    };
    let was_owned = match OwnerTableRegistry::get(table.table_name) {
        Some(kind) => {
            let record = quote_ident(kind.fk_column)?;
            let owned_in = |owners: &str| {
                Ok::<_, DbError>(format!(
                    r#"EXISTS (SELECT 1 FROM {} o WHERE o.{record} = gone."id" AND o."deletedAt" IS NULL)"#,
                    quote_ident(owners)?
                ))
            };
            let by_people = owned_in(kind.owner_user_table)?;
            let by_teams = owned_in(kind.owner_team_table)?;
            format!("({by_people} OR {by_teams})")
        }
        None => "FALSE".to_string(),
    };
    params.push(SqlParam::Text(table.table_name.to_string()));
    let resources = format!(
        r#"SELECT r."id", r."project", ${kind}::text, r."owned"
             FROM (SELECT gone.*, {was_owned} AS "owned" FROM gone) r
            WHERE r."owned" OR r."id" IN (SELECT "id" FROM carried)"#,
        kind = params.len(),
    );
    Ok(Noted { carried, resources })
}

/// Where the labels of the deleted resources are, for a rule that weighs a row by the labels of the
/// resource it names - and, by its own id, a row on a list of records by the labels of those of them
/// that are deleted.
pub(crate) fn labels_of_deleted() -> LabelJoin {
    LabelJoin {
        join_table: "ou_deleted_resource_labels".to_string(),
        source_fk: "resource_id".to_string(),
        target_fk: "label_id".to_string(),
    }
}

/// Whether a row of `table` can name a deleted resource in `column`: it is the key of no relation,
/// so a delete neither takes the row along nor empties the column.
pub(crate) fn can_name_deleted(table: &PgTableDescriptor, column: &str) -> bool {
    table
        .relations()
        .iter()
        .all(|relation| relation.join_column != Some(column))
}

/// The kinds whose deleted resources stay set apart from somebody.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetApartKinds {
    /// Those a resource of is set apart by an owner.
    pub by_owner: Vec<&'static str>,
    /// Those a resource of is set apart by a label.
    pub by_label: Vec<&'static str>,
}

impl SetApartKinds {
    pub(crate) fn is_empty(&self) -> bool {
        self.by_owner.is_empty() && self.by_label.is_empty()
    }

    /// Whether the row `resource` of `ou_deleted_resources` is set apart, in SQL that is never NULL.
    pub(crate) fn condition(&self, resource: &str, binder: &mut ParamBinder) -> String {
        let mut is_one_of = |kinds: &[&'static str]| {
            let kinds = kinds.iter().map(ToString::to_string).collect();
            let kinds = binder.push(SqlParam::TextArray(kinds));
            format!(r#"{resource}."kind" = ANY({kinds}::text[])"#)
        };
        let by_owner = is_one_of(&self.by_owner);
        let by_label = is_one_of(&self.by_label);
        format!(
            r#"(({by_owner} AND {resource}."was_owned") OR ({by_label} AND EXISTS (
                 SELECT 1 FROM "ou_deleted_resource_labels" c JOIN "Label" l ON l."_id" = c."label_id"
                  WHERE c."resource_id" = {resource}."resource_id")))"#
        )
    }
}

/// The deleted resources of `project_id` that `kinds` set apart, each with its kind.
pub(crate) async fn read_set_apart(
    pool: &PgPool,
    project_id: Uuid,
    kinds: &SetApartKinds,
) -> Result<Vec<(String, Uuid)>, sqlx::Error> {
    if kinds.is_empty() {
        return Ok(Vec::new());
    }
    let mut binder = ParamBinder::new();
    let project = binder.push(SqlParam::Uuid(project_id));
    let is_set_apart = kinds.condition("d", &mut binder);
    let sql = format!(
        r#"SELECT d."kind", d."resource_id" FROM "ou_deleted_resources" d
            WHERE d."project_id" = {project} AND {is_set_apart}"#
    );
    let params = binder.into_params();
    bind_sqlx_params(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())), &params)
        .fetch_all(pool)
        .await?
        .iter()
        .map(|row| Ok((row.try_get("kind")?, row.try_get("resource_id")?)))
        .collect()
}

/// Forgets the resources that no telemetry can be left of, and not a record that was on a list of
/// them while it is still there. Returns how many there were.
///
/// # Errors
///
/// When they cannot be deleted. They are tried again the next time.
pub async fn forget_old(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let is_gone = |(model, _, _): (&PgTableDescriptor, _, _)| {
        format!(
            r#" AND NOT EXISTS (SELECT 1 FROM "{}" r WHERE r."_id" = d."resource_id")"#,
            model.table_name
        )
    };
    let sql = format!(
        r#"DELETE FROM "ou_deleted_resources" d
            WHERE d."deleted_at" < now() - make_interval(days => $1){}"#,
        listed().map(is_gone).collect::<String>()
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(KEPT_DAYS)
        .execute(pool)
        .await
        .map(|deleted| deleted.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;

    fn delete_of(table: &PgTableDescriptor) -> Result<CompiledSql, DbError> {
        let sql = format!(
            r#"DELETE FROM "{}" t0 WHERE t0."_id" = $1"#,
            table.table_name
        );
        let params = vec![SqlParam::Uuid(Uuid::nil())];
        noting(table, CompiledSql { sql, params })
    }

    /// Of a status page it notes both kinds that are on a list of them: announcements, and their
    /// templates. Of an on-call schedule, the user groups that follow it.
    #[test]
    fn a_delete_notes_what_limited_a_resource_with_telemetry_or_what_is_on_it_and_nothing_else(
    ) -> Result<(), DbError> {
        let mut kinds = 0;
        for table in pg_tables() {
            let CompiledSql { sql, params } = delete_of(table)?;
            let noted: Vec<&SqlParam> = params.iter().skip(1).collect();
            let named = |kinds: &[&str]| -> Vec<SqlParam> {
                let text = |kind: &&str| SqlParam::Text(kind.to_string());
                kinds.iter().map(text).collect()
            };
            let expected = match table.table_name {
                "StatusPage" => {
                    named(&["StatusPageAnnouncement", "StatusPageAnnouncementTemplate"])
                }
                "OnCallDutyPolicySchedule" => named(&["WorkspaceUserGroup"]),
                name if has_telemetry(name) => named(&[name]),
                _ => Vec::new(),
            };
            assert_eq!(noted, expected.iter().collect::<Vec<_>>(), "{sql}");
            let is_noted = sql.contains(r#"INSERT INTO "ou_deleted_resources""#);
            assert_eq!(is_noted, !noted.is_empty(), "{sql}");
            for number in 2..2 + noted.len() {
                assert!(sql.contains(&format!("${number}::text")), "{sql}");
            }
            kinds += usize::from(has_telemetry(table.table_name));
        }
        let with_owners = OwnerTableRegistry::ALL
            .iter()
            .filter(|kind| kind.can_own_telemetry)
            .count();
        assert_eq!(kinds, with_owners + MEASURED_BY_ONEUPTIME.len());
        Ok(())
    }

    #[test]
    fn a_key_the_database_keeps_names_nothing_that_is_deleted() -> Result<(), String> {
        for (table, column, can) in [
            ("TelemetryException", "primaryEntityId", true),
            ("AIInsight", "resourceId", true),
            ("AIInsight", "dataStoreId", true),
            ("ServiceAINote", "serviceId", false),
        ] {
            let table = find_table(table).ok_or(table)?;
            assert_eq!(can_name_deleted(table, column), can, "{column}");
        }
        Ok(())
    }
}
