//! The files of its records that a read hands back (Node's `RelatedFileAccess`), by `PgService` on
//! a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): the ones their reader may see, and the record without any other.

use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{
    effective_relation_permissions, join_table_columns, DatabaseRequestType, DbError,
    InteractionProps, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgRelationDescriptor, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const OTHER: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
const ADA: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);
const BEA: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4444);
/// The one record of each kind.
const RECORD: Uuid = Uuid::from_u128(0x5555_5555_5555_4555_8555_5555_5555_5555);

/// A file of the project, two of the other one, and what each person uploaded in none.
const OURS: Uuid = Uuid::from_u128(0xa111_1111_1111_4111_8111_1111_1111_1111);
const THEIRS: Uuid = Uuid::from_u128(0xa222_2222_2222_4222_8222_2222_2222_2222);
const THEIR_PUBLIC: Uuid = Uuid::from_u128(0xa222_2222_2222_4222_8222_2222_2222_22ff);
const ADAS: Uuid = Uuid::from_u128(0xa333_3333_3333_4333_8333_3333_3333_3333);
const BEAS: Uuid = Uuid::from_u128(0xa444_4444_4444_4444_8444_4444_4444_4444);

struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: PgService,
}

impl World {
    /// Two projects, two people and the files.
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let project = |id: Uuid, name: &str| {
            format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{id}', 1, '{name}', '{name}')")
        };
        let person = |id: Uuid, name: &str| {
            format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{id}', 1, '{name}@example.com', '{name}')")
        };
        let file = |id: Uuid, project: Option<Uuid>, uploaded_by: Uuid, is_public: bool| {
            let project = project.map_or_else(|| "NULL".to_string(), |id| format!("'{id}'"));
            format!("INSERT INTO \"File\" (_id, version, \"projectId\", \"createdByUserId\", name, file, \"fileType\", slug, \"isPublic\") VALUES ('{id}', 1, {project}, '{uploaded_by}', 'shot.png', '\\x89504e47', 'image/png', '{id}', {is_public})")
        };
        for sql in [
            project(PROJECT, "acme"),
            project(OTHER, "globex"),
            person(ADA, "ada"),
            person(BEA, "bea"),
            file(OURS, Some(PROJECT), BEA, false),
            file(THEIRS, Some(OTHER), BEA, false),
            file(THEIR_PUBLIC, Some(OTHER), BEA, true),
            file(ADAS, None, ADA, false),
            file(BEAS, None, BEA, false),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
        }
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        Ok(Some(Self {
            _database: database,
            pool,
            service,
        }))
    }

    /// Stores the one record of `table`, in the project, and the records it is a part of. Nobody's
    /// are private.
    async fn store(
        &self,
        table: &'static PgTableDescriptor,
        stored: &mut BTreeSet<&'static str>,
    ) -> TestResult {
        let parents = table
            .relations()
            .iter()
            .filter(|relation| relation.relation_type != "many-to-many")
            .filter(|relation| !["File", "Project", "User"].contains(&relation.target_table))
            .filter_map(|relation| find_pg_table(relation.target_table));
        for kind in std::iter::once(table).chain(parents) {
            if !stored.insert(kind.table_name) {
                continue;
            }
            let mut record = any_record(kind, RECORD, PROJECT, |_| true);
            if record.contains_key("isPrivate") {
                record.insert("isPrivate".to_string(), json!(false));
            }
            store_record(&self.pool, kind.table_name, &record)
                .await
                .map_err(|error| format!("{}: {error}", kind.table_name))?;
        }
        Ok(())
    }

    /// Lets the record `id` of `table` name `files` by `relation`: the last one, where it names
    /// one.
    async fn name_files(
        &self,
        table: &PgTableDescriptor,
        relation: &PgRelationDescriptor,
        id: Uuid,
        files: &[Uuid],
    ) -> TestResult {
        for file in files {
            let sql = match (relation.join_table, relation.join_column) {
                (Some(join), _) => {
                    let (record_column, file_column) = join_table_columns(table, relation);
                    format!("INSERT INTO \"{join}\" (\"{record_column}\", \"{file_column}\") VALUES ($1, $2)")
                }
                (None, Some(column)) => {
                    let kind = table.table_name;
                    format!("UPDATE \"{kind}\" SET \"{column}\" = $2 WHERE _id = $1")
                }
                (None, None) => return Err(format!("no column of {}", table.table_name).into()),
            };
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(id)
                .bind(file)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// The record `id` of `table` as `props` read it, with `select` of `relation`.
    async fn read(
        &self,
        (table, relation): (&'static PgTableDescriptor, &PgRelationDescriptor),
        id: Uuid,
        select: &Value,
        props: &InteractionProps,
    ) -> Result<Option<PgRow>, DbError> {
        let select = PgRow::from_iter([(relation.property_name.to_string(), select.clone())]);
        self.service
            .find_one_by_id(table, id, Some(&select), props)
            .await
    }
}

fn of(
    table: &str,
    relation: &str,
) -> TestResult<(&'static PgTableDescriptor, &'static PgRelationDescriptor)> {
    let table = find_pg_table(table).ok_or("no such table")?;
    let mut relations = table.relations().iter();
    let relation = relations.find(|column| column.property_name == relation);
    Ok((table, relation.ok_or("no such relation")?))
}

/// Somebody who owns `projects`, signed in as `person`.
fn owner_of(projects: &[Uuid], person: Option<Uuid>) -> InteractionProps {
    let access = |project: &Uuid| {
        let access = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            ..UserTenantAccessPermission::default()
        };
        (project.to_string(), access)
    };
    let mut props = match person {
        Some(person) => InteractionProps::for_user(person.to_string(), Some(PROJECT.to_string())),
        None => {
            InteractionProps::for_api_key(PROJECT.to_string(), RECORD.to_string(), None::<String>)
        }
    };
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission = projects.iter().map(access).collect();
    props.user_global_access_permission = person.map(|_| UserGlobalAccessPermission {
        project_ids: projects.iter().map(Uuid::to_string).collect(),
        global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
    });
    props
}

/// The ids of the files `row` holds under `relation`, in order; none when it holds nothing there.
fn files_of(row: &PgRow, relation: &PgRelationDescriptor) -> Option<Vec<String>> {
    let held = row.get(relation.property_name)?;
    let files = held
        .as_array()
        .map_or(std::slice::from_ref(held), Vec::as_slice);
    let ids = files.iter().filter_map(|file| file["_id"].as_str());
    let mut ids: Vec<String> = ids.map(str::to_string).collect();
    ids.sort_unstable();
    Some(ids)
}

fn texts(ids: &[Uuid]) -> Vec<String> {
    ids.iter().map(Uuid::to_string).collect()
}

/// Every column of files there is: the reader gets a file of their own, and the record without
/// one of somebody else's.
#[tokio::test]
async fn every_column_of_files_hands_back_only_what_its_reader_may_see() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let member = owner_of(&[PROJECT], Some(ADA));
    let whole = json!({ "_id": true, "name": true, "file": true });
    let mut stored = BTreeSet::from(["User"]);
    let mut columns = 0;
    for table in pg_tables() {
        let names_files = |relation: &&PgRelationDescriptor| relation.target_table == "File";
        for relation in table.relations().iter().filter(names_files) {
            let kind = table.table_name;
            let column = format!("{kind}.{}", relation.property_name);
            columns += 1;
            // A person's picture is their own when they uploaded it; anything else is its project's.
            let (id, own, not_theirs) = match kind {
                "User" => (ADA, ADAS, BEAS),
                _ => (RECORD, OURS, THEIRS),
            };
            world.store(table, &mut stored).await?;
            world.name_files(table, relation, id, &[own]).await?;
            let read = world.read((table, relation), id, &whole, &member).await;
            if effective_relation_permissions(table, relation, DatabaseRequestType::Read).is_empty()
            {
                let refusal = format!(
                    "You do not have permissions to select on - {}.",
                    relation.property_name
                );
                assert!(
                    matches!(&read, Err(DbError::NotAuthorized(words)) if words.starts_with(&refusal)),
                    "{column}: {read:?}"
                );
                continue;
            }
            let read = read
                .map_err(|error| format!("{column}: {error}"))?
                .ok_or_else(|| format!("{column}: not found"))?;
            assert_eq!(files_of(&read, relation), Some(texts(&[own])), "{column}");
            let held = &read[relation.property_name];
            let file = held.get(0).unwrap_or(held);
            assert_eq!(file["name"], "shot.png", "{column}");
            assert!(!file["file"].is_null(), "{column}: {file}");

            world.name_files(table, relation, id, &[not_theirs]).await?;
            let read = world.read((table, relation), id, &whole, &member).await?;
            let read = read.ok_or_else(|| format!("{column}: not found"))?;
            let left = relation.join_table.map(|_| texts(&[own]));
            assert_eq!(files_of(&read, relation), left, "{column}");
            assert_eq!(read["_id"], json!(id), "{column}");
        }
    }
    assert!(columns >= 24, "{columns} columns of files");
    Ok(())
}

#[tokio::test]
async fn a_record_is_read_with_the_files_its_reader_may_see() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (table, attachments) = of("Incident", "postmortemAttachments")?;
    let mut stored = BTreeSet::new();
    world.store(table, &mut stored).await?;
    let all = [OURS, THEIRS, THEIR_PUBLIC, ADAS, BEAS];
    world.name_files(table, attachments, RECORD, &all).await?;

    let across = InteractionProps {
        is_multi_tenant_request: true,
        tenant_id: None,
        ..owner_of(&[PROJECT, OTHER], Some(ADA))
    };
    let name = json!({ "name": true });
    for (who, props, seen) in [
        (
            "a member",
            owner_of(&[PROJECT], Some(ADA)),
            vec![OURS, THEIR_PUBLIC, ADAS],
        ),
        (
            "a key",
            owner_of(&[PROJECT], None),
            vec![OURS, THEIR_PUBLIC],
        ),
        (
            "a member of both",
            across,
            vec![OURS, THEIRS, THEIR_PUBLIC, ADAS],
        ),
        ("OneUptime", InteractionProps::root(), all.to_vec()),
        (
            "a server admin",
            InteractionProps::master_admin(Some(ADA.to_string())),
            all.to_vec(),
        ),
    ] {
        let read = world
            .read((table, attachments), RECORD, &name, &props)
            .await;
        let read = read
            .map_err(|error| format!("{who}: {error}"))?
            .ok_or_else(|| format!("{who}: not found"))?;
        assert_eq!(files_of(&read, attachments), Some(texts(&seen)), "{who}");
    }

    // The ids of its files are the record's own data, whoever may see the files.
    let member = owner_of(&[PROJECT], Some(ADA));
    for ids in [json!(true), json!({ "_id": true })] {
        let read = world
            .read((table, attachments), RECORD, &ids, &member)
            .await?;
        let read = read.ok_or("not found")?;
        assert_eq!(files_of(&read, attachments), Some(texts(&all)), "{ids}");
    }

    // A person's own picture is theirs, whatever project it was uploaded in.
    let (people, picture) = of("User", "profilePictureFile")?;
    for (person, seen) in [(BEA, Some(texts(&[THEIRS]))), (ADA, None)] {
        world.name_files(people, picture, person, &[THEIRS]).await?;
        let themself = InteractionProps {
            tenant_id: None,
            ..owner_of(&[], Some(person))
        };
        let read = world
            .read((people, picture), person, &name, &themself)
            .await?;
        let read = read.ok_or("not found")?;
        assert_eq!(files_of(&read, picture), seen, "{person}");
    }
    Ok(())
}
