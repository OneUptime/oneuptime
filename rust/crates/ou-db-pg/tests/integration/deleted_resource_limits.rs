//! What kept the telemetry of a resource from somebody is written down as the resource is deleted
//! (#18735), over a real PostgreSQL: for every kind that telemetry is kept of, whether it had an
//! owner and which labels it carried. And so are the labels of a status page, for the announcements
//! that were on it.

use std::collections::BTreeSet;
use std::sync::Arc;

use ou_db_pg::deleted_resource_limits::{forget_old, has_telemetry};
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, LabelJoin, OwnerTableRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_schema_ir::pg_tables;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The `number`-th record of a test: their first digits differ, which the records' own unique
/// values are made from.
pub(super) fn id(number: u128) -> Uuid {
    Uuid::from_u128(number << 104)
}

/// A record of `kind` with only what the database asks for, and with `more`.
pub(super) async fn stored(
    pool: &PgPool,
    kind: &str,
    id: Uuid,
    project: Uuid,
    more: Value,
) -> TestResult {
    let table = find_table(kind).ok_or_else(|| format!("no table {kind}"))?;
    let mut row = any_record(table, id, project, |column| !column.nullable);
    row.extend(more.as_object().cloned().unwrap_or_default());
    store_record(pool, kind, &row)
        .await
        .map_err(|error| format!("{kind}: {error}").into())
}

pub(super) async fn give_label(pool: &PgPool, kind: &str, record: Uuid, label: Uuid) -> TestResult {
    let table = find_table(kind).ok_or_else(|| format!("no table {kind}"))?;
    let labels = LabelJoin::of(table).ok_or_else(|| format!("{kind} carries no labels"))?;
    let row = json!({ labels.source_fk: record, labels.target_fk: label });
    store_record(pool, &labels.join_table, row.as_object().ok_or("row")?)
        .await
        .map_err(|error| format!("{kind}: {error}").into())
}

/// What is written down of the deleted resources of `project`: each with its kind, whether it had
/// an owner, and its labels.
async fn noted(
    pool: &PgPool,
    project: Uuid,
) -> Result<BTreeSet<(Uuid, String, bool, Vec<Uuid>)>, sqlx::Error> {
    let rows: Vec<(Uuid, String, bool, Vec<Uuid>)> = sqlx::query_as(
        r#"SELECT d."resource_id", d."kind", d."was_owned",
                  ARRAY(SELECT c."label_id" FROM "ou_deleted_resource_labels" c
                         WHERE c."resource_id" = d."resource_id" ORDER BY c."label_id")
             FROM "ou_deleted_resources" d WHERE d."project_id" = $1"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

pub(super) fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

/// One resource with two labels, one with an owner, one whose owner was taken away, and one that
/// never had either, of every kind.
#[tokio::test]
async fn every_kind_with_telemetry_leaves_what_limited_it_when_it_is_deleted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool);
    let kinds: Vec<_> = pg_tables()
        .iter()
        .filter(|table| has_telemetry(table.table_name))
        .collect();
    assert_eq!(kinds.len(), 24);
    let (project, [first, second]) = (id(1), [id(2), id(3)]);
    stored(&pool, "Project", project, project, json!({})).await?;
    let mut expected = BTreeSet::new();
    for (number, table) in (1..).zip(kinds) {
        let kind = table.table_name;
        let [labelled, owned, was_owned, open] = [1, 2, 3, 4].map(|nth| id(number * 16 + nth));
        for resource in [labelled, owned, was_owned, open] {
            stored(&pool, kind, resource, project, json!({})).await?;
        }
        if LabelJoin::of(table).is_some() {
            for label in [second, first] {
                give_label(&pool, kind, labelled, label).await?;
            }
            expected.insert((labelled, kind.to_string(), false, vec![first, second]));
        }
        if let Some(owners) = OwnerTableRegistry::get(kind) {
            // A person owns the one kind, a team the next.
            let of =
                [owners.owner_user_table, owners.owner_team_table][usize::from(number % 2 == 0)];
            let gone = json!("2026-12-01T00:00:00Z");
            stored(
                &pool,
                of,
                owned,
                project,
                json!({ owners.fk_column: owned }),
            )
            .await?;
            let taken_away = json!({ owners.fk_column: was_owned, "deletedAt": gone });
            stored(&pool, of, was_owned, project, taken_away).await?;
            expected.insert((owned, kind.to_string(), true, Vec::new()));
        }

        let all = Map::from_iter([("projectId".to_string(), json!(project))]);
        let deleted = db
            .delete_by(table, DeleteBy::new(all, InteractionProps::root()))
            .await
            .map_err(|error| format!("{kind}: {error}"))?;
        assert_eq!(deleted, 4, "{kind}");
    }
    assert_eq!(noted(&pool, project).await?, expected);
    Ok(())
}

/// The daily clean-up deletes the rows that are only marked as deleted, and it writes down the
/// same. Other records leave nothing.
#[tokio::test]
async fn a_row_that_was_only_marked_leaves_the_same_and_other_records_leave_nothing() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool);
    let (project, label, host, incident) = (id(1), id(2), id(3), id(4));
    stored(&pool, "Project", project, project, json!({})).await?;
    let marked = json!({ "deletedAt": "2026-01-01T00:00:00Z" });
    stored(&pool, "Host", host, project, marked).await?;
    stored(&pool, "Incident", incident, project, json!({})).await?;
    for (kind, record) in [("Host", host), ("Incident", incident)] {
        give_label(&pool, kind, record, label).await?;
        let table = find_table(kind).ok_or("no table")?;
        let for_good = DeleteBy::by_id(record, InteractionProps::root());
        assert_eq!(db.hard_delete_by(table, for_good).await?, 1, "{kind}");
    }
    let expected = BTreeSet::from([(host, "Host".to_string(), false, vec![label])]);
    assert_eq!(noted(&pool, project).await?, expected);
    Ok(())
}

/// It goes with the project, and once no telemetry can be left of the resource.
#[tokio::test]
async fn it_is_kept_as_long_as_the_telemetry_can_be() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool);
    let table = find_table("Service").ok_or("no table")?;
    let (project, other, label) = (id(1), id(2), id(3));
    let [longest_ago, long_ago, of_other] = [4, 5, 6].map(id);
    for project in [project, other] {
        stored(&pool, "Project", project, project, json!({})).await?;
    }
    for (service, of) in [
        (longest_ago, project),
        (long_ago, project),
        (of_other, other),
    ] {
        stored(&pool, "Service", service, of, json!({})).await?;
        give_label(&pool, "Service", service, label).await?;
        db.delete_one_by_id(table, service, false, &InteractionProps::root())
            .await?;
    }
    // Telemetry is kept for 3,650 days at most.
    for (service, days) in [(longest_ago, 3_681), (long_ago, 3_670)] {
        sqlx::query(
            r#"UPDATE "ou_deleted_resources" SET "deleted_at" = now() - make_interval(days => $2)
                WHERE "resource_id" = $1"#,
        )
        .bind(service)
        .bind(days)
        .execute(&pool)
        .await?;
    }
    assert_eq!(forget_old(&pool).await?, 1);
    let expected = BTreeSet::from([(long_ago, "Service".to_string(), false, vec![label])]);
    assert_eq!(noted(&pool, project).await?, expected);
    assert_eq!(noted(&pool, other).await?.len(), 1);

    let projects = find_table("Project").ok_or("no table")?;
    db.delete_one_by_id(projects, other, false, &InteractionProps::root())
        .await?;
    assert_eq!(noted(&pool, other).await?, BTreeSet::new());
    let labels: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "ou_deleted_resource_labels""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(labels, 1, "the labels go with their resource");
    Ok(())
}

/// The labels of each deleted status page are written down for what was on it, and kept for as long as
/// that is there: an announcement is not telemetry, which comes to an end.
#[tokio::test]
async fn the_labels_of_a_status_page_are_kept_as_long_as_what_was_on_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool);
    let (project, [first, second]) = (id(1), [id(2), id(3)]);
    let [of_first, of_second, unlabelled] = [4, 5, 6].map(id);
    let [on_both, on_first, on_unlabelled, template] = [7, 8, 9, 10].map(id);
    stored(&pool, "Project", project, project, json!({})).await?;
    for page in [of_first, of_second, unlabelled] {
        stored(&pool, "StatusPage", page, project, json!({})).await?;
    }
    give_label(&pool, "StatusPage", of_first, first).await?;
    give_label(&pool, "StatusPage", of_second, second).await?;
    for (kind, list, key, record, pages) in [
        (
            "StatusPageAnnouncement",
            "AnnouncementStatusPage",
            "announcementId",
            on_both,
            vec![of_first, of_second],
        ),
        (
            "StatusPageAnnouncement",
            "AnnouncementStatusPage",
            "announcementId",
            on_first,
            vec![of_first],
        ),
        (
            "StatusPageAnnouncement",
            "AnnouncementStatusPage",
            "announcementId",
            on_unlabelled,
            vec![unlabelled],
        ),
        (
            "StatusPageAnnouncementTemplate",
            "AnnouncementTemplateStatusPage",
            "announcementTemplateId",
            template,
            vec![of_first],
        ),
    ] {
        stored(&pool, kind, record, project, json!({})).await?;
        for page in pages {
            let on_it = json!({ key: record, "statusPageId": page });
            store_record(&pool, list, on_it.as_object().ok_or("row")?).await?;
        }
    }
    let root = InteractionProps::root();
    for page in [of_first, of_second, unlabelled] {
        let pages = find_table("StatusPage").ok_or("no table")?;
        assert_eq!(db.delete_one_by_id(pages, page, false, &root).await?, 1);
    }
    let announcement =
        |id: Uuid, labels: Vec<Uuid>| (id, "StatusPageAnnouncement".to_string(), false, labels);
    let of_template = (
        template,
        "StatusPageAnnouncementTemplate".to_string(),
        false,
        vec![first],
    );
    let expected = [
        announcement(on_both, vec![first, second]),
        announcement(on_first, vec![first]),
        of_template.clone(),
    ];
    assert_eq!(noted(&pool, project).await?, BTreeSet::from(expected));

    sqlx::query(r#"UPDATE "ou_deleted_resources" SET "deleted_at" = now() - interval '99 years'"#)
        .execute(&pool)
        .await?;
    let announcements = find_table("StatusPageAnnouncement").ok_or("no table")?;
    db.delete_one_by_id(announcements, on_both, false, &root)
        .await?;
    assert_eq!(forget_old(&pool).await?, 1);
    let expected = [announcement(on_first, vec![first]), of_template];
    assert_eq!(noted(&pool, project).await?, BTreeSet::from(expected));
    Ok(())
}
