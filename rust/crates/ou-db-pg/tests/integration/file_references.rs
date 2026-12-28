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

#[tokio::test]
async fn deleting_project_monitor_rules_or_nested_groups_hides_published_images() -> TestResult {
    let (_database, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let root = InteractionProps::root();
    let page_id = Uuid::parse_str(PAGE)?;
    let project_id = Uuid::parse_str(PROJECT)?;
    let other_project_id = Uuid::parse_str(OTHER)?;

    let insert_public_file = |id: Uuid, pid: Uuid, token: &str| {
        let pool = pool.clone();
        let token = token.to_string();
        async move {
            sqlx::query(
                r#"INSERT INTO "File" (_id, version, "projectId", "createdByUserId", name, file, "fileType", slug, "isPublic", "imageAccessToken")
                   VALUES ($1, 1, $2, $3::uuid, 'img.png', '\x89504e47', 'image/png', $4, true, $5)"#,
            )
            .bind(id)
            .bind(pid)
            .bind(ADA)
            .bind(id.to_string())
            .bind(&token)
            .execute(&pool)
            .await
        }
    };
    let is_public = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>(r#"SELECT "isPublic" FROM "File" WHERE _id = $1"#)
                .bind(id)
                .fetch_one(&pool)
                .await
        }
    };

    // Files for all three deletion scenarios plus one shared image and one file in OTHER project.
    let f_mon_rule = Uuid::new_v4();
    let f_grp_rule = Uuid::new_v4();
    let f_nested_res = Uuid::new_v4();
    let f_deep_res = Uuid::new_v4();
    let f_nested_rule_res = Uuid::new_v4();
    let f_still_shown = Uuid::new_v4();
    let f_proj_only = Uuid::new_v4();
    let f_other_proj = Uuid::new_v4();

    let tok_mon_rule = "aa111111111111111111111111111111";
    let tok_grp_rule = "bb222222222222222222222222222222";
    let tok_nested_res = "cc333333333333333333333333333333";
    let tok_deep_res = "dd444444444444444444444444444444";
    let tok_nested_rule_res = "ee555555555555555555555555555555";
    let tok_still_shown = "ff666666666666666666666666666666";
    let tok_proj_only = "11777777777777777777777777777777";
    let tok_other_proj = "22888888888888888888888888888888";

    for (fid, pid, tok) in [
        (f_mon_rule, project_id, tok_mon_rule),
        (f_grp_rule, project_id, tok_grp_rule),
        (f_nested_res, project_id, tok_nested_res),
        (f_deep_res, project_id, tok_deep_res),
        (f_nested_rule_res, project_id, tok_nested_rule_res),
        (f_still_shown, project_id, tok_still_shown),
        (f_proj_only, project_id, tok_proj_only),
        (f_other_proj, other_project_id, tok_other_proj),
    ] {
        insert_public_file(fid, pid, tok).await?;
    }

    let img = |tok: &str| format!("![x](/api/file/image/access-token/{tok})");

    // Live unrelated resource keeping `tok_still_shown` published.
    let live_res = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (_id, version, "projectId", "statusPageId", "displayName", "displayDescription", "order")
           VALUES ($1, 1, $2, $3, 'Live', $4, 1)"#,
    )
    .bind(live_res)
    .bind(project_id)
    .bind(page_id)
    .bind(img(tok_still_shown))
    .execute(&pool)
    .await?;

    // (2a) Deleting StatusPageMonitorRule hides images on its cascaded StatusPageResource.
    let mon_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageMonitorRule" (_id, version, "projectId", "statusPageId", name)
           VALUES ($1, 1, $2, $3, 'Rule 1')"#,
    )
    .bind(mon_rule_id)
    .bind(project_id)
    .bind(page_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (_id, version, "projectId", "statusPageId", "statusPageMonitorRuleId", "displayName", "displayDescription", "order")
           VALUES ($1, 1, $2, $3, $4, 'Rule Res', $5, 2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(page_id)
    .bind(mon_rule_id)
    .bind(format!("{} {}", img(tok_mon_rule), img(tok_still_shown)))
    .execute(&pool)
    .await?;
    service
        .delete_one_by_id(table("StatusPageMonitorRule")?, mon_rule_id, false, &root)
        .await?;
    assert!(
        !is_public(f_mon_rule).await?,
        "StatusPageMonitorRule delete must hide its resource image"
    );
    assert!(
        is_public(f_still_shown).await?,
        "image still shown elsewhere must stay public"
    );

    // (2b) Deleting StatusPageMonitorGroupRule hides images on its cascaded StatusPageResource.
    let grp_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageMonitorGroupRule" (_id, version, "projectId", "statusPageId", name)
           VALUES ($1, 1, $2, $3, 'Group Rule 1')"#,
    )
    .bind(grp_rule_id)
    .bind(project_id)
    .bind(page_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (_id, version, "projectId", "statusPageId", "statusPageMonitorGroupRuleId", "displayName", "displayDescription", "order")
           VALUES ($1, 1, $2, $3, $4, 'Group Rule Res', $5, 3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(page_id)
    .bind(grp_rule_id)
    .bind(img(tok_grp_rule))
    .execute(&pool)
    .await?;
    service
        .delete_one_by_id(
            table("StatusPageMonitorGroupRule")?,
            grp_rule_id,
            false,
            &root,
        )
        .await?;
    assert!(
        !is_public(f_grp_rule).await?,
        "StatusPageMonitorGroupRule delete must hide its resource image"
    );

    // (3) Deleting parent StatusPageGroup g1 hides images on g1 > g2 > resource,
    // g1 > g2 > g3 > resource, and g1 > g2 > StatusPageMonitorRule > resource.
    let g1 = Uuid::new_v4();
    let g2 = Uuid::new_v4();
    let g3 = Uuid::new_v4();
    let g2_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageGroup" (_id, version, "projectId", "statusPageId", "parentStatusPageGroupId", name, slug, "order")
           VALUES
             ($1, 1, $4, $5, NULL, 'G1', 'g1', 1),
             ($2, 1, $4, $5, $1,   'G2', 'g2', 2),
             ($3, 1, $4, $5, $2,   'G3', 'g3', 3)"#,
    )
    .bind(g1)
    .bind(g2)
    .bind(g3)
    .bind(project_id)
    .bind(page_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageMonitorRule" (_id, version, "projectId", "statusPageId", "statusPageGroupId", name)
           VALUES ($1, 1, $2, $3, $4, 'G2 Rule')"#,
    )
    .bind(g2_rule)
    .bind(project_id)
    .bind(page_id)
    .bind(g2)
    .execute(&pool)
    .await?;
    for (gid, rid, desc, ord) in [
        (Some(g2), None, img(tok_nested_res), 4),
        (Some(g3), None, img(tok_deep_res), 5),
        (None, Some(g2_rule), img(tok_nested_rule_res), 6),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPageResource" (_id, version, "projectId", "statusPageId", "statusPageGroupId", "statusPageMonitorRuleId", "displayName", "displayDescription", "order")
               VALUES ($1, 1, $2, $3, $4, $5, 'Nested Res', $6, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(page_id)
        .bind(gid)
        .bind(rid)
        .bind(desc)
        .bind(ord)
        .execute(&pool)
        .await?;
    }
    service
        .delete_one_by_id(table("StatusPageGroup")?, g1, false, &root)
        .await?;
    assert!(
        !is_public(f_nested_res).await?,
        "g1 > g2 > resource image must become private"
    );
    assert!(
        !is_public(f_deep_res).await?,
        "g1 > g2 > g3 > resource image must become private"
    );
    assert!(
        !is_public(f_nested_rule_res).await?,
        "g1 > g2 > rule > resource image must become private"
    );
    assert!(is_public(f_still_shown).await?);

    // (1) Deleting Project hides every remaining public file of that project while leaving
    // files of OTHER project untouched.
    service
        .delete_one_by_id(table("Project")?, project_id, false, &root)
        .await?;
    assert!(
        !is_public(f_proj_only).await?,
        "deleting Project must mark its public files private"
    );
    assert!(
        !is_public(f_still_shown).await?,
        "deleting Project must mark all its remaining public files private"
    );
    assert!(
        is_public(f_other_proj).await?,
        "deleting Project must not affect another project's files"
    );
    Ok(())
}

/// Regression for #21738: when one surface table cannot be read (e.g. lock timeout while an
/// ACCESS EXCLUSIVE lock is held on `StatusPageGroup`) during an update that removes an image
/// from an incident, the image MUST stay public (`File.isPublic = true`) because it is still
/// shown on `StatusPageGroup`, and the failure must be logged. Once the lock clears and the last
/// reference is removed, the image becomes private as normal.
#[tokio::test]
async fn failed_surface_read_during_update_keeps_still_shown_image_public() -> TestResult {
    let (database, pool, _service) = ou_testkit::or_skip!(seeded().await?);
    let root = InteractionProps::root();
    let page_id = Uuid::parse_str(PAGE)?;
    let project_id = Uuid::parse_str(PROJECT)?;

    // Build a service pool with a short lock_timeout (150ms) so locking StatusPageGroup fails
    // deterministically and quickly just like a 3s lock_timeout in production.
    let short_opts: sqlx::postgres::PgConnectOptions = database.url().parse()?;
    let short_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(short_opts.options([("jit", "off"), ("lock_timeout", "150ms")]))
        .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(short_pool.clone(), None)),
        PgServiceConfig::default(),
    );

    let file_id = Uuid::new_v4();
    let token = "aa99887766554433221100ffeeddccbb";
    let markdown_with_img = format!("See screenshot ![shot](/api/file/image/access-token/{token})");

    sqlx::query(
        r#"INSERT INTO "File" (_id, version, "projectId", "createdByUserId", name, file, "fileType", slug, "isPublic", "imageAccessToken")
           VALUES ($1, 1, $2, $3::uuid, 'shot.png', '\x89504e47', 'image/png', $4, true, $5)"#,
    )
    .bind(file_id)
    .bind(project_id)
    .bind(ADA)
    .bind(file_id.to_string())
    .bind(token)
    .execute(&pool)
    .await?;

    // StatusPageGroup shows the same image on the status page.
    let group_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageGroup" (_id, version, "projectId", "statusPageId", name, slug, description, "order")
           VALUES ($1, 1, $2, $3, 'Core', 'core-lock-test', $4, 1)"#,
    )
    .bind(group_id)
    .bind(project_id)
    .bind(page_id)
    .bind(&markdown_with_img)
    .execute(&pool)
    .await?;

    // Visible Incident also shows the same image.
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'inv-lock', '#ff0000', true, 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Major', 'maj-lock', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (_id, version, "projectId", title, description, slug, "currentIncidentStateId", "incidentSeverityId", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'Outage', $3, $4, $5, $6, true)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(&markdown_with_img)
    .bind(format!("inc-lock-{}", inc_id.simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    // Hold ACCESS EXCLUSIVE lock on StatusPageGroup in another transaction while updating Incident.
    let mut locker = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "StatusPageGroup" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *locker)
        .await?;

    let log = ou_testkit::CapturedLog::default();
    let listening = log.listen();
    service
        .update_one_by_id(
            table("Incident")?,
            inc_id,
            row(json!({ "description": "Image removed from incident" })),
            None,
            &root,
        )
        .await?;
    drop(listening);

    locker.rollback().await?;

    // Image MUST still be public because StatusPageGroup could not be read during the lock.
    let still_public: bool = sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE _id = $1"#)
        .bind(file_id)
        .fetch_one(&pool)
        .await?;
    assert!(
        still_public,
        "failed surface read must keep File.isPublic = true instead of hiding still-shown images"
    );
    assert!(
        log.lines()
            .iter()
            .any(|line| line.contains("Could not tell whether images are still shown")),
        "failed surface read must be logged, got: {:?}",
        log.lines()
    );

    // Once the lock is gone and the group also drops the image, it becomes private cleanly.
    service
        .update_one_by_id(
            table("StatusPageGroup")?,
            group_id,
            row(json!({ "description": "Image removed from group too" })),
            None,
            &root,
        )
        .await?;
    let after_last_removed: bool =
        sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE _id = $1"#)
            .bind(file_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        !after_last_removed,
        "after lock clears and last reference is removed, File.isPublic must become false"
    );

    short_pool.close().await;
    Ok(())
}
