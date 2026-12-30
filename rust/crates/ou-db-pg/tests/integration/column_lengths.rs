//! A text longer than its column is refused before it is written, with the column's name, and one
//! of exactly its length is saved: each text column of each model, over a real PostgreSQL holding
//! the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use async_trait::async_trait;
use ou_db_pg::metadata::is_server_owned_on_update;
use ou_db_pg::query::is_virtual_column;
use ou_db_pg::testing::{any_record, fresh_pool, holds_a_time_zone, store_record};
use ou_db_pg::{
    check_text_length, effective_column_permissions, CreateBy, DatabaseRequestType, DbError,
    HookContext, InteractionProps, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgColumnDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PERSON: &str = "44444444-4444-4444-8444-444444444444";
const STORED: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555555);
const CREATED: Uuid = Uuid::from_u128(0x66666666_6666_4666_8666_666666666666);

/// Node's table of lengths (`ColumnLength`), by the type of the column.
const LENGTHS: [(&str, usize); 14] = [
    ("Color", 10),
    ("Description", 500),
    ("Domain", 100),
    ("Email", 100),
    ("Hashed String", 255),
    ("Long Text", 500),
    ("Name", 50),
    ("One Time Password", 8),
    ("Password", 500),
    ("Phone", 30),
    ("Short URL", 100),
    ("Slug", 100),
    ("Text", 100),
    ("Version", 30),
];

/// The most characters `column` takes of a person, or, of a write `is_own` to OneUptime, what the
/// database holds. A hashed value may have any length: its hash is stored. A time zone or a field
/// with fixed choices is one of a list, and none has a name that long.
fn longest(column: &PgColumnDescriptor, is_own: bool) -> Option<usize> {
    let of_type = LENGTHS
        .iter()
        .filter(|(of, _)| !is_own && column.column_type == Some(*of))
        .map(|(_, length)| *length);
    let of_database = column.length.filter(|_| !column.encrypted);
    of_type
        .chain(of_database.and_then(|length| length.parse().ok()))
        .min()
        .filter(|_| {
            !column.hashed
                && !holds_a_time_zone(column)
                && (is_own || column.values_it_takes().is_empty())
        })
}

/// A text of `length` characters that `column` of `table` takes for what it holds.
fn text_of(table: &PgTableDescriptor, column: &PgColumnDescriptor, length: usize) -> String {
    let filled = |start: &str, end: &str| {
        let rest = length.saturating_sub(start.len() + end.len());
        format!("{start}{}{end}", "a".repeat(rest))
    };
    match (column.column_type.unwrap_or_default(), table.table_name) {
        // The one address declared as plain text is a promo code's.
        ("Email", _) | ("Text", "PromoCode") if column.name.ends_with("mail") => {
            filled("", "@example.com")
        }
        ("Phone", _) => format!("+{}", "1".repeat(length - 1)),
        ("Version", _) => filled("1.0.0-", ""),
        ("Domain", _) => filled(
            "an-example-of-a-long-name-of-a-part-of-a-domain.",
            ".example.com",
        ),
        ("Short URL", _) => filled("https://example.com/", ""),
        // One character of two bytes.
        _ => "é".repeat(length),
    }
}

fn refusal(column: &PgColumnDescriptor, longest: usize) -> DbError {
    let name = column.name;
    DbError::BadData(if column.encrypted {
        format!(
            "The value of {name} can be at most {longest} characters long. Shorten it and try again."
        )
    } else {
        format!("{name} length cannot be more than {longest} characters")
    })
}

/// Whether only OneUptime writes `column` of a record that is there.
fn is_own(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    is_server_owned_on_update(table, column)
        || effective_column_permissions(table, column, DatabaseRequestType::Update).is_empty()
}

fn columns(table: &PgTableDescriptor) -> impl Iterator<Item = &PgColumnDescriptor> {
    let name = table.table_name;
    (table.columns().iter()).filter(move |column| !is_virtual_column(name, column.name))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn service_over(pool: &PgPool, hooks: PgHookRegistry) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )
}

/// The database of `pool` again, without asking for the records a write names.
async fn unchecked(pool: &PgPool) -> TestResult<PgPool> {
    let options = pool.connect_options().as_ref().clone();
    let options = options.options([("session_replication_role", "replica")]);
    Ok(PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?)
}

/// The record `id` of `kind`, as the database holds it.
async fn stored(pool: &PgPool, kind: &str, id: Uuid) -> TestResult<Value> {
    let sql = format!(r#"SELECT to_jsonb(row) FROM "{kind}" row WHERE _id = $1"#);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

/// What of `written` the record `id` does not hold as it was sent. A secret is not compared: it
/// is stored encrypted.
async fn not_saved(
    pool: &PgPool,
    table: &PgTableDescriptor,
    id: Uuid,
    written: &PgRow,
) -> TestResult<Vec<String>> {
    let kind = table.table_name;
    let saved = stored(pool, kind, id).await?;
    Ok(columns(table)
        .filter(|column| !column.encrypted)
        .filter_map(|column| written.get(column.name).map(|value| (column.name, value)))
        .filter(|(name, value)| saved[*name] != **value)
        .map(|(name, _)| format!("{kind}.{name}: {}", saved[name]))
        .collect())
}

#[tokio::test]
async fn a_change_of_any_text_is_held_to_the_length_of_its_column() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let pool = unchecked(&pool).await?;
    let service = service_over(&pool, PgHookRegistry::default());
    let person = InteractionProps::master_admin(Some(PERSON));
    let oneuptime = InteractionProps::root_no_hooks();
    let (mut wrong, mut refused, mut saved) = (Vec::new(), 0, 0);
    for table in pg_tables() {
        let kind = table.table_name;
        // There is one record of the server's own settings, and the database has it already.
        let id = if kind == "GlobalConfig" {
            Uuid::nil()
        } else {
            store_record(&pool, kind, &any_record(table, STORED, STORED, |_| true))
                .await
                .map_err(|error| format!("{kind}: {error}"))?;
            STORED
        };
        for (is_own_write, props) in [(false, &person), (true, &oneuptime)] {
            let mut of_length = PgRow::new();
            for column in columns(table).filter(|c| is_own(table, c) == is_own_write) {
                let Some(longest) = longest(column, is_own_write) else {
                    continue;
                };
                let text = json!(text_of(table, column, longest + 1));
                let longer = PgRow::from_iter([(column.name.to_string(), text)]);
                let answer = service
                    .update_one_by_id(table, id, longer, None, props)
                    .await;
                if answer.as_ref().err() == Some(&refusal(column, longest)) {
                    refused += 1;
                } else {
                    wrong.push(format!("{kind}.{}: {answer:?}", column.name));
                }
                // A phone number has fewer digits than its column takes.
                if column.column_type != Some("Phone") {
                    let text = json!(text_of(table, column, longest));
                    of_length.insert(column.name.to_string(), text);
                }
            }
            if of_length.is_empty() {
                continue;
            }
            saved += of_length.len();
            match service
                .update_one_by_id(table, id, of_length.clone(), None, props)
                .await
            {
                Ok(_) => wrong.extend(not_saved(&pool, table, id, &of_length).await?),
                Err(error) => wrong.push(format!("{kind}, all at their length: {error}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(refused > 4_000 && saved > 4_000, "{refused} {saved}");
    Ok(())
}

#[tokio::test]
async fn a_new_record_is_held_to_the_length_of_each_of_its_columns() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let pool = unchecked(&pool).await?;
    let service = service_over(&pool, PgHookRegistry::default());
    let props = InteractionProps::root_no_hooks();
    // The file each record names is one of its project, uploaded by its person.
    let files = find_pg_table("File").ok_or("no files")?;
    store_record(
        &pool,
        "File",
        &any_record(files, CREATED, CREATED, |_| true),
    )
    .await?;
    let (mut wrong, mut refused) = (Vec::new(), 0);
    for table in pg_tables() {
        let kind = table.table_name;
        if kind == "GlobalConfig" {
            continue;
        }
        if kind == "File" {
            sqlx::query(r#"DELETE FROM "File""#).execute(&pool).await?;
        }
        let mut record = any_record(table, CREATED, CREATED, |_| true);
        for column in columns(table).filter(|column| column.sql_type == "bytea") {
            record.insert(column.name.to_string(), json!("aGVsbG8="));
        }
        let mut of_length = PgRow::new();
        // The slug is made of the name, the hash of a key of the key, and who made the record is
        // not for the write to say.
        for column in columns(table)
            .filter(|column| column.column_type != Some("Slug"))
            .filter(|column| !column.name.ends_with("KeyHash"))
            .filter(|column| !column.name.ends_with("ActorType"))
        {
            let Some(longest) = longest(column, true) else {
                continue;
            };
            let mut longer = record.clone();
            let text = json!(text_of(table, column, longest + 1));
            longer.insert(column.name.to_string(), text);
            let answer = service.create(table, longer, &props, vec![]).await;
            if answer.as_ref().err() == Some(&refusal(column, longest)) {
                refused += 1;
            } else {
                wrong.push(format!("{kind}.{}: {answer:?}", column.name));
            }
            if column.column_type != Some("Phone") {
                let text = json!(text_of(table, column, longest));
                of_length.insert(column.name.to_string(), text);
            }
        }
        if of_length.is_empty() {
            continue;
        }
        let mut full = record;
        full.extend(of_length.clone());
        match service.create(table, full, &props, vec![]).await {
            Ok(_) => wrong.extend(not_saved(&pool, table, CREATED, &of_length).await?),
            Err(error) => wrong.push(format!("{kind}, all at their length: {error}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(refused > 2_000, "{refused}");
    Ok(())
}

/// Makes the description of each new label longer.
struct LongerDescription;

#[async_trait]
impl ModelHooks for LongerDescription {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let description = create_by.data["description"].as_str().unwrap_or_default();
        let description = description.repeat(6);
        create_by
            .data
            .insert("description".to_string(), json!(description));
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn a_text_a_hook_or_the_database_makes_longer_is_refused_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let pool = unchecked(&pool).await?;
    let mut hooks = PgHookRegistry::default();
    hooks.register("Label", Arc::new(LongerDescription))?;
    let service = service_over(&pool, hooks);
    let labels = find_pg_table("Label").ok_or("no labels")?;
    let props = InteractionProps::root();
    let label = |description: String| {
        let label = json!({ "projectId": STORED, "name": "web", "color": "#000000", "description": description });
        service.create(labels, row(label), &props, vec![])
    };
    let too_long = "description length cannot be more than 500 characters";
    let refused = label("a".repeat(100)).await;
    assert_eq!(refused.err(), Some(DbError::BadData(too_long.to_string())));

    let made = label("a".repeat(80)).await?;
    let id = Uuid::parse_str(made.record["_id"].as_str().ok_or("no id")?)?;
    let mut change = UpdateBy::by_id(id, Map::new(), props.clone());
    change.row_write_sql.insert(
        "description".to_string(),
        r#""description" || repeat('a', 21)"#.to_string(),
    );
    let refused = service.update_by(labels, change).await;
    let too_long = "A text in this request is too long: it can be at most 500 characters long. Shorten it and try again.";
    assert_eq!(refused.err(), Some(DbError::BadData(too_long.to_string())));
    assert_eq!(
        stored(&pool, "Label", id).await?["description"],
        "a".repeat(480)
    );
    Ok(())
}

#[tokio::test]
async fn a_text_nobody_is_told_about_is_cut_to_what_its_column_holds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let pool = unchecked(&pool).await?;
    let service = service_over(&pool, PgHookRegistry::default());
    let clusters = find_pg_table("KubernetesCluster").ok_or("no clusters")?;
    let cluster = any_record(clusters, STORED, STORED, |column| !column.nullable);
    store_record(&pool, "KubernetesCluster", &cluster).await?;

    // The one has a length in the database, the other keeps OneUptime's whole text.
    let written = row(json!({
        "description": "é".repeat(501),
        "aiAccessLastError": "é".repeat(2_000),
    }));
    let is_there = service
        .update_columns_by_id_without_hooks(clusters, STORED, written)
        .await?;
    assert!(is_there);
    let kept = stored(&pool, "KubernetesCluster", STORED).await?;
    assert_eq!(kept["description"], "é".repeat(500));
    assert_eq!(kept["aiAccessLastError"], "é".repeat(2_000));
    Ok(())
}

#[test]
fn a_write_with_sql_of_its_own_asks_the_same() {
    assert_eq!(check_text_length("User", "name", &"é".repeat(50)), Ok(()));
    assert_eq!(
        check_text_length("User", "name", &"é".repeat(51)),
        Err(DbError::BadData(
            "name length cannot be more than 50 characters".to_string()
        ))
    );
    let unknown = check_text_length("User", "nickname", "Ada");
    assert!(matches!(unknown, Err(DbError::Database(_))), "{unknown:?}");
}
