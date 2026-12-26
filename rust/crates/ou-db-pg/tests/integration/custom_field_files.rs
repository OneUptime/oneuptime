//! What File and Multiple files custom fields hold (Node's `CustomFieldFiles`), by `PgService` on
//! a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it
//! unless `OU_TEST_REQUIRE_SERVICES=1`): each file as the file itself says it is, only what the
//! field takes, and no file once nothing holds it.

use ou_db_pg::metadata::custom_field_definition_table;
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{
    DbError, InteractionProps, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const OTHER: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
const API_KEY: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);
/// An id no file has.
const NO_FILE: Uuid = Uuid::from_u128(0xa999_9999_9999_4999_8999_9999_9999_9999);

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const MEGABYTE: usize = 1024 * 1024;

/// The fields that the records of both projects have, whatever their kind, and their types.
const FIELDS: [(&str, &str); 3] = [
    ("Report", "File"),
    ("Evidence", "MultipleFiles"),
    ("Notes", "Text"),
];

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

/// Every kind of record that has custom fields, and the table that defines them.
fn kinds() -> Vec<(&'static PgTableDescriptor, &'static str)> {
    pg_tables()
        .iter()
        .filter_map(|table| Some((table, custom_field_definition_table(table)?)))
        .collect()
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A file as a field stores it.
fn stored(id: Uuid, name: &str, file_type: &str, size: usize) -> Value {
    json!({ "fileId": id, "name": name, "fileType": file_type, "size": size })
}

/// An API key that owns the project.
fn api_key() -> InteractionProps {
    let mut props =
        InteractionProps::for_api_key(PROJECT.to_string(), API_KEY.to_string(), None::<String>);
    props.current_plan = Some(PlanType::Enterprise);
    let access = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectOwner")],
        ..UserTenantAccessPermission::default()
    };
    props
        .user_tenant_access_permission
        .insert(PROJECT.to_string(), access);
    props
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, DbError>, expected: &str) -> TestResult {
    match result {
        Err(DbError::BadData(message)) if message == expected => Ok(()),
        other => Err(format!("expected the refusal {expected:?}, got {other:?}").into()),
    }
}

struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: PgService,
}

impl World {
    /// Two projects whose records have [`FIELDS`].
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        for (id, name) in [(PROJECT, "acme"), (OTHER, "globex")] {
            sqlx::query(
                r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, $2, $2)"#,
            )
            .bind(id)
            .bind(name)
            .execute(&pool)
            .await?;
        }
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let world = Self {
            _database: database,
            pool,
            service,
        };
        let definitions: BTreeSet<&str> = kinds().into_iter().map(|(_, fields)| fields).collect();
        for definitions in definitions {
            for project in [PROJECT, OTHER] {
                for (name, field_type) in FIELDS {
                    world.define(definitions, project, name, field_type).await?;
                }
            }
        }
        Ok(Some(world))
    }

    async fn define(
        &self,
        definitions: &str,
        project: Uuid,
        name: &str,
        field_type: &str,
    ) -> TestResult {
        let sql = format!(
            r#"INSERT INTO "{definitions}" (version, "projectId", name, "customFieldType")
               VALUES (1, $1, $2, $3)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project)
            .bind(name)
            .bind(field_type)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Uploads a file of `head` and then zeros, `size` bytes in all.
    async fn upload(
        &self,
        project: Option<Uuid>,
        (name, file_type): (&str, &str),
        head: &[u8],
        size: usize,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let zeros = i32::try_from(size.saturating_sub(head.len()))?;
        sqlx::query(
            r#"INSERT INTO "File" (_id, version, "projectId", name, "fileType", slug, file)
               VALUES ($1, 1, $2, $3, $4, $5, $6 || decode(repeat('00', $7), 'hex'))"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(file_type)
        .bind(id.to_string())
        .bind(head)
        .bind(zeros)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Uploads a picture of `size` bytes to the project.
    async fn picture(&self, name: &str, size: usize) -> TestResult<Uuid> {
        let kind = (name, "image/png");
        self.upload(Some(PROJECT), kind, PNG, size).await
    }

    /// Stores a record of `table` with the custom fields `fields`, as they are.
    async fn store(
        &self,
        table: &'static PgTableDescriptor,
        project: Uuid,
        fields: &Value,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut record = any_record(table, id, project, |column| !column.nullable);
        if record.contains_key("isPrivate") {
            record.insert("isPrivate".to_string(), json!(false));
        }
        record.insert("customFields".to_string(), fields.clone());
        store_record(&self.pool, table.table_name, &record)
            .await
            .map_err(|error| format!("{}: {error}", table.table_name))?;
        Ok(id)
    }

    /// Has `props` give the record `id` of `table` the custom fields `fields`.
    async fn set(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        fields: &Value,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let data = row(json!({ "customFields": fields }));
        self.service
            .update_one_by_id(table, id, data, None, props)
            .await
    }

    /// The custom fields that the record `id` of `table` has.
    async fn custom_fields(&self, table: &PgTableDescriptor, id: Uuid) -> TestResult<Value> {
        let kind = table.table_name;
        let sql = format!(r#"SELECT "customFields" FROM "{kind}" WHERE _id = $1"#);
        let fields: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(fields.unwrap_or_default())
    }

    /// Those of `files` that are there.
    async fn left_of(&self, files: &[Uuid]) -> TestResult<Vec<Uuid>> {
        let left = sqlx::query_scalar(
            r#"SELECT _id FROM "File" WHERE _id = ANY($1) ORDER BY array_position($1, _id)"#,
        );
        Ok(left.bind(files).fetch_all(&self.pool).await?)
    }

    /// A new status page of the project, made by an API key.
    async fn create_page(&self, name: &str, fields: &Value) -> Result<Uuid, DbError> {
        let data = json!({ "projectId": PROJECT, "name": name, "customFields": fields });
        self.create_page_as(&api_key(), data).await
    }

    async fn create_page_as(&self, props: &InteractionProps, data: Value) -> Result<Uuid, DbError> {
        let pages = table("StatusPage").map_err(DbError::BadData)?;
        let made = self.service.create(pages, row(data), props, vec![]).await?;
        let id = made.record.get("_id").and_then(Value::as_str);
        id.and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::BadData("no id".to_string()))
    }
}

#[tokio::test]
async fn a_field_holds_each_file_as_the_file_says_it_is() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pdf = ("Report.pdf", "application/pdf");
    let report = world.upload(Some(PROJECT), pdf, b"%PDF-1.7", 3000).await?;
    let picture = world.picture("shot.png", 8).await?;
    let text = ("router.log", "text/plain");
    let log = world.upload(Some(PROJECT), text, b"link up", 7).await?;
    // By its id, as a reference to it and as the file itself. What else is said of it counts for
    // nothing.
    let sent = json!({
        "Report": { "fileId": report.to_string().to_uppercase(), "name": "other.exe", "size": 1 },
        "Evidence": [
            picture,
            { "_id": log, "name": "other.txt", "fileType": "image/png" },
        ],
        "Notes": log,
        "Priority": 3,
    });
    let held = json!({
        "Report": stored(report, "Report.pdf", "application/pdf", 3000),
        "Evidence": [
            stored(picture, "shot.png", "image/png", 8),
            stored(log, "router.log", "text/plain", 7),
        ],
        "Notes": log,
        "Priority": 3,
    });

    let kinds = kinds();
    assert_eq!(kinds.len(), 14);
    for (table, _) in kinds {
        let kind = table.table_name;
        let record = world
            .store(table, PROJECT, &json!({ "Priority": 1 }))
            .await?;
        let updated = world.set(table, record, &sent, &api_key()).await;
        assert_eq!(updated, Ok(1), "{kind}");
        assert_eq!(world.custom_fields(table, record).await?, held, "{kind}");
        // What a page reads and sends back stays as it is.
        world.set(table, record, &held, &api_key()).await?;
        assert_eq!(world.custom_fields(table, record).await?, held, "{kind}");
    }

    // And so does a new record, whoever makes it and whether or not its hooks run.
    let mut without_hooks = api_key();
    without_hooks.ignore_hooks = true;
    let pages = table("StatusPage")?;
    for (name, props) in [
        ("An API key's", api_key()),
        ("Without hooks", without_hooks),
        ("OneUptime's own", InteractionProps::root()),
    ] {
        let data = json!({ "projectId": PROJECT, "name": name, "customFields": sent });
        let page = world.create_page_as(&props, data).await?;
        assert_eq!(world.custom_fields(pages, page).await?, held, "{name}");
    }
    assert_eq!(
        world.left_of(&[report, picture, log]).await?,
        [report, picture, log]
    );
    Ok(())
}

#[tokio::test]
async fn a_file_that_the_field_does_not_take_is_refused() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pages = table("StatusPage")?;
    let picture = ("shot.png", "image/png");
    let ours = world.picture("shot.png", 8).await?;
    let theirs = world.upload(Some(OTHER), picture, PNG, 8).await?;
    let nobodys = world.upload(None, picture, PNG, 8).await?;
    let too_large = world.picture("large.png", 10 * MEGABYTE + 1).await?;
    let drawing = ("logo.svg", "image/svg+xml");
    let drawing = world.upload(Some(PROJECT), drawing, b"<svg/>", 6).await?;
    let renamed = ("page.pdf", "application/pdf");
    let renamed = world.upload(Some(PROJECT), renamed, b"<html>", 6).await?;
    let mut eleven = Vec::new();
    for number in 0..11 {
        let name = format!("{number}.png");
        eleven.push(world.picture(&name, 8).await?);
    }
    // As much as a field holds, and one byte more.
    let mut large = Vec::new();
    for number in 0..5 {
        let name = format!("large {number}.png");
        large.push(world.picture(&name, 10 * MEGABYTE).await?);
    }
    let mut too_much = large.clone();
    too_much.push(ours);

    let held = json!({ "Report": stored(ours, "shot.png", "image/png", 8), "Priority": 1 });
    let page = world.store(pages, PROJECT, &held).await?;
    let not_found = r#"One of the files for "Report" could not be found. Upload it again."#;
    for (fields, reason) in [
        (json!({ "Report": NO_FILE }), not_found),
        (json!({ "Report": theirs }), not_found),
        (
            json!({ "Report": { "fileId": nobodys, "name": "shot.png" } }),
            not_found,
        ),
        (
            json!({ "Evidence": [ours, theirs] }),
            r#"One of the files for "Evidence" could not be found. Upload it again."#,
        ),
        (
            json!({ "Report": too_large }),
            r#""large.png" is larger than 10 MB, the most a file in "Report" can be."#,
        ),
        (
            json!({ "Report": drawing }),
            r#""Report" does not take files like "logo.svg". It takes documents, spreadsheets, presentations, pictures, text, ZIP archives and packet captures."#,
        ),
        (
            json!({ "Evidence": [ours, renamed] }),
            r#""page.pdf" does not hold what its type says. Upload the file as it was saved, not renamed."#,
        ),
        (
            json!({ "Report": [ours] }),
            r#""Report" holds one file: send the file's id, or { "fileId": "<id>" }."#,
        ),
        (
            json!({ "Evidence": [ours, "router.log"] }),
            r#""Evidence" holds a list of files: send a list of file ids, or of { "fileId": "<id>" }."#,
        ),
        (
            json!({ "Evidence": [ours, { "fileId": ours }] }),
            r#""Evidence" lists the same file more than once."#,
        ),
        (
            json!({ "Evidence": eleven }),
            r#""Evidence" holds at most 10 files, but was sent 11."#,
        ),
        (
            json!({ "Evidence": too_much }),
            r#""Evidence" holds at most 50 MB of files, and these come to 50.1 MB."#,
        ),
    ] {
        let updated = world.set(pages, page, &fields, &api_key()).await;
        assert_refused(updated, reason).map_err(|error| format!("an update: {error}"))?;
        let created = world.create_page("New", &fields).await;
        assert_refused(created, reason).map_err(|error| format!("a create: {error}"))?;
    }
    assert_eq!(world.custom_fields(pages, page).await?, held);

    let full = json!({ "Report": eleven[0], "Evidence": large });
    let page = world.create_page("Full", &full).await?;
    let fields = world.custom_fields(pages, page).await?;
    assert_eq!(fields["Evidence"].as_array().map(Vec::len), Some(5));
    let full = json!({ "Evidence": eleven[1..] });
    world.set(pages, page, &full, &api_key()).await?;
    let fields = world.custom_fields(pages, page).await?;
    assert_eq!(fields["Evidence"].as_array().map(Vec::len), Some(10));
    Ok(())
}

/// OneUptime copies a monitor's values to its incidents and a template's to what is made from it:
/// nobody goes without the record because one of their files does not fit.
#[tokio::test]
async fn what_oneuptime_writes_itself_leaves_out_a_file_that_does_not_fit() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pages = table("StatusPage")?;
    let ours = world.picture("shot.png", 8).await?;
    let picture = ("shot.png", "image/png");
    let theirs = world.upload(Some(OTHER), picture, PNG, 8).await?;
    let renamed = ("page.pdf", "application/pdf");
    let renamed = world.upload(Some(PROJECT), renamed, b"<html>", 6).await?;
    let sent = json!({
        "Report": theirs,
        "Evidence": [NO_FILE, renamed, ours, theirs, ours],
        "Notes": "As it is",
    });
    let held = json!({
        "Evidence": [stored(ours, "shot.png", "image/png", 8)],
        "Notes": "As it is",
    });
    let root = InteractionProps::root();
    let data = json!({ "projectId": PROJECT, "name": "New", "customFields": sent });
    let made = world.create_page_as(&root, data).await?;
    assert_eq!(world.custom_fields(pages, made).await?, held);
    let page = world.store(pages, PROJECT, &json!({})).await?;
    world.set(pages, page, &sent, &root).await?;
    assert_eq!(world.custom_fields(pages, page).await?, held);

    // Of more than a field holds, it takes those that there is room for.
    let mut files = Vec::new();
    for number in 0..6 {
        let name = format!("large {number}.png");
        files.push(world.picture(&name, 10 * MEGABYTE).await?);
    }
    files.push(ours);
    world
        .set(pages, page, &json!({ "Evidence": files }), &root)
        .await?;
    let fields = world.custom_fields(pages, page).await?;
    assert_eq!(fields["Evidence"].as_array().map(Vec::len), Some(5));
    Ok(())
}

#[tokio::test]
async fn a_file_that_the_field_holds_already_is_not_checked_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pages = table("StatusPage")?;
    let held = world.picture("shot.png", 8).await?;
    let gone = stored(NO_FILE, "gone.png", "image/png", 8);
    let fields = json!({
        "Report": stored(held, "shot.png", "image/png", 8),
        "Evidence": [gone],
    });
    let page = world.store(pages, PROJECT, &fields).await?;
    sqlx::query(r#"UPDATE "File" SET "fileType" = 'image/svg+xml' WHERE _id = $1"#)
        .bind(held)
        .execute(&world.pool)
        .await?;

    // Sent back with another field changed, a file that no field would take now stays. One that
    // is not there any more is held no longer.
    let sent = json!({ "Report": fields["Report"], "Evidence": [gone], "Notes": "New" });
    world.set(pages, page, &sent, &api_key()).await?;
    let now = json!({ "Report": stored(held, "shot.png", "image/svg+xml", 8), "Notes": "New" });
    assert_eq!(world.custom_fields(pages, page).await?, now);

    let into_another_field = json!({ "Evidence": [held] });
    let refusal = r#""Evidence" does not take files like "shot.png". It takes documents, spreadsheets, presentations, pictures, text, ZIP archives and packet captures."#;
    let updated = world
        .set(pages, page, &into_another_field, &api_key())
        .await;
    assert_refused(updated, refusal)?;
    assert_eq!(world.custom_fields(pages, page).await?, now);
    Ok(())
}

#[tokio::test]
async fn a_file_is_deleted_once_nothing_holds_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (pages, teams) = (table("StatusPage")?, table("Team")?);
    let mut files = Vec::new();
    for number in 0..5 {
        let name = format!("{number}.png");
        files.push(world.picture(&name, 8).await?);
    }
    let [first, second, third, fourth, logo] = files[..] else {
        return Err("five files".into());
    };
    let everything = json!({ "Report": first, "Evidence": [second, third] });
    let page = world.create_page("Status", &everything).await?;

    // Neither a change of something else nor one that is refused lets go of a file.
    let name = row(json!({ "name": "Acme Status" }));
    world
        .service
        .update_one_by_id(pages, page, name, None, &api_key())
        .await?;
    let refused = json!({ "Report": NO_FILE });
    assert!(world.set(pages, page, &refused, &api_key()).await.is_err());
    assert_eq!(world.left_of(&files).await?, files);

    // The first is replaced, and the third moves to the field that held it.
    let replaced = json!({ "Report": third, "Evidence": [second, fourth] });
    world.set(pages, page, &replaced, &api_key()).await?;
    assert_eq!(
        world.left_of(&files).await?,
        [second, third, fourth, logo],
        "the file that was replaced is deleted"
    );

    // Another record holds the second, a template the fourth, and a column the logo.
    let shared = json!({ "Evidence": [second] });
    let team = world.store(teams, PROJECT, &json!({})).await?;
    world.set(teams, team, &shared, &api_key()).await?;
    let templates = table("IncidentTemplate")?;
    let template = world.store(templates, PROJECT, &json!({})).await?;
    let in_the_template = json!({ "Report": fourth });
    let root = InteractionProps::root();
    world
        .set(templates, template, &in_the_template, &root)
        .await?;
    sqlx::query(r#"UPDATE "StatusPage" SET "logoFileId" = $1 WHERE _id = $2"#)
        .bind(logo)
        .bind(page)
        .execute(&world.pool)
        .await?;
    let with_the_logo = json!({ "Evidence": [second, third, fourth, logo] });
    world.set(pages, page, &with_the_logo, &api_key()).await?;
    world.set(pages, page, &Value::Null, &api_key()).await?;
    assert_eq!(world.left_of(&files).await?, [second, fourth, logo]);

    // Held by nothing else, a file goes with its record.
    world.set(teams, team, &json!({}), &root).await?;
    assert_eq!(world.left_of(&files).await?, [fourth, logo]);
    world
        .service
        .delete_one_by_id(templates, template, false, &api_key())
        .await?;
    assert_eq!(world.left_of(&files).await?, [logo]);
    Ok(())
}

#[tokio::test]
async fn an_update_of_several_records_lets_go_of_the_files_of_each() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pages = table("StatusPage")?;
    let root = InteractionProps::root();
    let picture = ("shot.png", "image/png");
    let theirs = world.upload(Some(OTHER), picture, PNG, 8).await?;
    let mut files = Vec::new();
    for name in ["first.png", "second.png", "both.png"] {
        files.push(world.picture(name, 8).await?);
    }
    let [first, second, both] = files[..] else {
        return Err("three files".into());
    };
    let mut records = Vec::new();
    for (project, file) in [(PROJECT, first), (PROJECT, second), (OTHER, theirs)] {
        let page = world.store(pages, project, &json!({})).await?;
        world
            .set(pages, page, &json!({ "Report": file }), &root)
            .await?;
        records.push(page);
    }

    let update = |project: Option<Uuid>, fields: Value| {
        let query = project.map(|id| ("projectId".to_string(), json!(id)));
        let data = row(json!({ "customFields": fields }));
        let mut update = UpdateBy::new(Map::from_iter(query), data, root.clone());
        update.limit = 100;
        world.service.update_by(pages, update)
    };
    let of_both = update(Some(PROJECT), json!({ "Report": both })).await?;
    assert_eq!(of_both, 2);
    let held = json!({ "Report": stored(both, "both.png", "image/png", 8) });
    for page in &records[..2] {
        assert_eq!(world.custom_fields(pages, *page).await?, held);
    }
    assert_eq!(world.left_of(&files).await?, [both]);

    // The fields of two projects are two sets of fields, and a file is one project's.
    world
        .define("StatusPageCustomField", OTHER, "Extra", "File")
        .await?;
    let refusal = "This write changes records of several projects whose file custom fields differ. Write the records of one project at a time.";
    assert_refused(update(None, json!({ "Report": both })).await, refusal)?;
    assert_eq!(world.left_of(&[both, theirs]).await?, [both, theirs]);
    assert_eq!(update(None, json!({ "Notes": "None" })).await?, 3);
    assert_eq!(world.left_of(&[both, theirs]).await?, Vec::<Uuid>::new());
    Ok(())
}

/// Values that were stored as they were sent are described by the update from the files they name.
#[tokio::test]
async fn files_set_before_the_update_are_described_after_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let release = ou_db_pg::rust_schema_migrations();
    let update = release
        .iter()
        .position(|migration| migration.name == "DescribeFilesOfCustomFields")
        .ok_or("no such migration")?;
    ou_db_pg::run_schema_migrations(&world.pool, &release[..update]).await?;

    let picture = ("shot.png", "image/png");
    let ours = world.picture("shot.png", 12).await?;
    let log = ("", "text/plain");
    let log = world.upload(Some(PROJECT), log, b"link up", 7).await?;
    let theirs = world.upload(Some(OTHER), picture, PNG, 8).await?;
    let described = json!({
        "Report": stored(ours, "shot.png", "image/png", 12),
        "Notes": ours,
    });
    let mut records = Vec::new();
    for (table, _) in kinds() {
        for (before, after) in [
            (json!({ "Report": ours, "Notes": ours }), described.clone()),
            (described.clone(), described.clone()),
            (
                json!({
                    "Report": { "_type": "ObjectID", "value": ours.to_string().to_uppercase() },
                    "Evidence": [
                        { "fileId": theirs },
                        { "_id": log },
                        "router.log",
                        { "fileId": ours, "name": "other.png" },
                    ],
                    "Priority": 3,
                }),
                json!({
                    "Report": stored(ours, "shot.png", "image/png", 12),
                    "Evidence": [
                        { "fileId": theirs },
                        stored(log, &log.to_string(), "text/plain", 7),
                        "router.log",
                        stored(ours, "shot.png", "image/png", 12),
                    ],
                    "Priority": 3,
                }),
            ),
            (
                json!({ "Report": NO_FILE, "Evidence": [] }),
                json!({ "Report": NO_FILE, "Evidence": [] }),
            ),
            (Value::Null, Value::Null),
        ] {
            let record = world.store(table, PROJECT, &before).await?;
            records.push((table, record, after));
        }
    }

    // Twice, as the pods of a release start.
    for _ in 0..2 {
        ou_db_pg::run_schema_migrations(&world.pool, &release).await?;
        for (table, record, after) in &records {
            let now = world.custom_fields(table, *record).await?;
            assert_eq!(now, *after, "{}", table.table_name);
        }
    }
    Ok(())
}
