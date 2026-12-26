//! Which files a record may point at (Node's `FileOwnership`), held to by `PgService` on a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): a project's record at a file uploaded in that project, a
//! person at a file they uploaded, whoever writes it. A file of another owner and one that is
//! not there are answered alike.

use ou_db_pg::{
    DbError, InteractionProps, ListChange, ListChanges, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
const ADA: &str = "33333333-3333-4333-8333-333333333333";
const BEA: &str = "44444444-4444-4444-8444-444444444444";
const PAGE: &str = "55555555-5555-4555-8555-555555555555";
/// A file of the project, one of the other project, and each person's own.
const OURS: &str = "a1111111-1111-4111-8111-111111111111";
const THEIRS: &str = "a2222222-2222-4222-8222-222222222222";
const ADAS: &str = "a3333333-3333-4333-8333-333333333333";
const BEAS: &str = "a4444444-4444-4444-8444-444444444444";
/// An id no file has.
const NO_FILE: &str = "a9999999-9999-4999-8999-999999999999";

const LOGO_REFUSED: &str = "The logo's file could not be found. Upload the logo again.";
const PICTURE_REFUSED: &str =
    "The profile picture's file could not be found. Upload the profile picture again.";
const ATTACHMENTS_REFUSED: &str = "One of the attachments could not be found. Upload it again.";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, DbError>, expected: &str) -> TestResult {
    match result {
        Err(DbError::BadData(message)) if message == expected => Ok(()),
        other => Err(format!("expected the refusal {expected:?}, got {other:?}").into()),
    }
}

async fn seeded(
) -> Result<Option<(ou_testkit::TestPgDatabase, PgPool, PgService)>, Box<dyn std::error::Error>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let file = |id: &str, project: Option<&str>, uploaded_by: &str| {
        let project = project.map_or_else(|| "NULL".to_string(), |id| format!("'{id}'"));
        format!(
            "INSERT INTO \"File\" (_id, version, \"projectId\", \"createdByUserId\", name, file, \"fileType\", slug, \"isPublic\") VALUES ('{id}', 1, {project}, '{uploaded_by}', 'shot.png', '\\x89504e47', 'image/png', '{id}', false)"
        )
    };
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme'), ('{OTHER}', 1, 'Globex', 'globex')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{ADA}', 1, 'ada@example.com', 'ada'), ('{BEA}', 1, 'bea@example.com', 'bea')"),
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{PAGE}', 1, '{PROJECT}', 'Status', 'acme-status')"),
        file(OURS, Some(PROJECT), ADA),
        file(THEIRS, Some(OTHER), ADA),
        file(ADAS, None, ADA),
        file(BEAS, None, BEA),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    Ok(Some((database, pool, service)))
}

/// The id `column` of `table`'s row `id` holds.
async fn held(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let sql = format!("SELECT \"{column}\"::text FROM \"{table}\" WHERE _id = '{id}'");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_projects_record_points_only_at_the_projects_own_files() -> TestResult {
    let (_database, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let pages = table("StatusPage")?;
    let page = Uuid::parse_str(PAGE)?;
    // Held for everyone who writes, OneUptime's own work included.
    let root = InteractionProps::root();

    for file in [THEIRS, ADAS, NO_FILE] {
        for logo in [
            json!({ "logoFileId": file }),
            json!({ "logoFile": { "_id": file } }),
        ] {
            let update = service.update_one_by_id(pages, page, row(logo.clone()), None, &root);
            assert_refused(update.await, LOGO_REFUSED)
                .map_err(|error| format!("{logo}: {error}"))?;
        }
        let data = json!({ "projectId": PROJECT, "name": "New", "faviconFileId": file });
        let created = service.create(pages, row(data), &root, vec![]).await;
        let refusal = "The favicon's file could not be found. Upload the favicon again.";
        assert_refused(created, refusal)?;
    }
    // No file is looked for under a text that is no ID.
    let no_id = row(json!({ "logoFileId": "not-an-id" }));
    let update = service.update_one_by_id(pages, page, no_id, None, &root);
    let refusal = "Invalid ID for \"logoFileId\" in the data: \"not-an-id\". An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".";
    assert_refused(update.await, refusal)?;
    assert_eq!(held(&pool, "StatusPage", "logoFileId", PAGE).await?, None);

    let logo = row(json!({ "logoFileId": OURS.to_uppercase() }));
    service
        .update_one_by_id(pages, page, logo, None, &root)
        .await?;
    let kept = held(&pool, "StatusPage", "logoFileId", PAGE).await?;
    assert_eq!(kept.as_deref(), Some(OURS));
    let data = json!({ "projectId": PROJECT, "name": "New", "faviconFileId": OURS });
    service.create(pages, row(data), &root, vec![]).await?;

    // A logo the page holds already may be sent again with a change of something else, also one
    // it was given before files were held to their owners; another may not take its place.
    sqlx::query(r#"UPDATE "StatusPage" SET "logoFileId" = $1::uuid WHERE _id = $2::uuid"#)
        .bind(THEIRS)
        .bind(PAGE)
        .execute(&pool)
        .await?;
    let same = row(json!({ "logoFileId": THEIRS, "name": "Acme Status" }));
    service
        .update_one_by_id(pages, page, same, None, &root)
        .await?;
    let another = row(json!({ "logoFileId": ADAS }));
    let update = service.update_one_by_id(pages, page, another, None, &root);
    assert_refused(update.await, LOGO_REFUSED)?;
    let cleared = row(json!({ "logoFileId": null }));
    service
        .update_one_by_id(pages, page, cleared, None, &root)
        .await?;
    assert_eq!(held(&pool, "StatusPage", "logoFileId", PAGE).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_note_attaches_only_its_projects_files() -> TestResult {
    let (_database, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let announcements = table("StatusPageAnnouncement")?;
    let root = InteractionProps::root();
    let announced = |attachments: Value| {
        row(json!({
            "projectId": PROJECT,
            "title": "Maintenance",
            "description": "Tonight",
            "showAnnouncementAt": "2026-12-17T10:00:00.000Z",
            "attachments": attachments,
        }))
    };
    let refused = announced(json!([OURS, THEIRS]));
    let created = service.create(announcements, refused, &root, vec![]).await;
    assert_refused(created, ATTACHMENTS_REFUSED)?;

    let created = service
        .create(
            announcements,
            announced(json!([{ "_id": OURS }])),
            &root,
            vec![],
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("no id")?;
    let attach = |file: &str| -> Result<ListChanges, uuid::Error> {
        let change = ListChange {
            add: vec![Uuid::parse_str(file)?],
            remove: Vec::new(),
        };
        Ok(ListChanges::from([("attachments".to_string(), change)]))
    };
    // Added to the list, or the list written anew.
    let added = service.update_one_by_id(announcements, id, Map::new(), Some(attach(ADAS)?), &root);
    assert_refused(added.await, ATTACHMENTS_REFUSED)?;
    let anew = row(json!({ "attachments": [OURS, NO_FILE] }));
    let update = UpdateBy::by_id(id, anew, root.clone());
    assert_refused(
        service.update_by(announcements, update).await,
        ATTACHMENTS_REFUSED,
    )?;
    let attached: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "StatusPageAnnouncementFile" WHERE "statusPageAnnouncementId" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(attached, 1);
    Ok(())
}

#[tokio::test]
async fn a_persons_picture_is_one_they_uploaded() -> TestResult {
    let (_database, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let users = table("User")?;
    let root = InteractionProps::root();
    let ada = Uuid::parse_str(ADA)?;
    for file in [BEAS, NO_FILE] {
        let picture = row(json!({ "profilePictureId": file }));
        let update = service.update_one_by_id(users, ada, picture, None, &root);
        assert_refused(update.await, PICTURE_REFUSED)?;
    }
    assert_eq!(held(&pool, "User", "profilePictureId", ADA).await?, None);
    let picture = row(json!({ "profilePictureId": ADAS }));
    service
        .update_one_by_id(users, ada, picture, None, &root)
        .await?;
    let kept = held(&pool, "User", "profilePictureId", ADA).await?;
    assert_eq!(kept.as_deref(), Some(ADAS));
    Ok(())
}
