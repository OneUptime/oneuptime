//! What a create answers is the record as the database keeps it, for every kind of record: a field
//! the request did not name holds what a read a moment later shows (#17290; `OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use crate::api::{Api, TestResult};
use http::{Method, StatusCode};
use ou_base_api::router::TABLES_WITHOUT_ROUTES;
use ou_db_pg::rbac::effective_column_permissions;
use ou_db_pg::testing::{any_record, fresh_database, store_record};
use ou_db_pg::{DatabaseRequestType, SqlxPgExecutor};
use ou_schema_ir::{find_pg_table, pg_tables};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
/// The records that new ones name, and what those name themselves.
const NAMED: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6666);
const ELSE: Uuid = Uuid::from_u128(0x7777_7777_7777_4777_8777_7777_7777_7777);

/// What a create answers beside what somebody may read: the keys it answers once.
const ANSWERED_ONCE: [(&str, &str); 4] = [
    ("ApiKey", "apiKey"),
    ("ProjectSCIM", "bearerToken"),
    ("SecurityBlocklistFeed", "secret"),
    ("StatusPageSCIM", "bearerToken"),
];

/// Stores a record of each kind that others name, and makes its person a member of the project.
/// What they name themselves is another: some kinds have one record for each two it names.
async fn store_what_records_name(pool: &PgPool) -> TestResult {
    let kinds: BTreeSet<&str> = pg_tables()
        .iter()
        .flat_map(|table| table.relations())
        .map(|relation| relation.target_table)
        .chain(["TeamMember"])
        .collect();
    for kind in kinds {
        let table = find_pg_table(kind).ok_or(kind)?;
        let mut record = any_record(table, NAMED, PROJECT, |column| !column.nullable);
        if kind != "TeamMember" {
            name_instead(&mut record, NAMED, ELSE);
            record.insert("_id".to_string(), json!(NAMED));
        }
        // Nobody picks a value that is archived.
        if let Some(is_archived) = record.get_mut("isArchived") {
            *is_archived = json!(false);
        }
        store_record(pool, kind, &record)
            .await
            .map_err(|error| format!("{kind}: {error}"))?;
    }
    Ok(())
}

/// Makes `record` name `other` wherever it names `named`.
fn name_instead(record: &mut Map<String, Value>, named: Uuid, other: Uuid) {
    for value in record.values_mut() {
        if *value == json!(named) {
            *value = json!(other);
        }
    }
}

#[tokio::test]
async fn a_record_of_every_kind_is_answered_as_it_is_read_a_moment_later() -> TestResult {
    let database = ou_testkit::or_skip!(fresh_database().await?);
    // What the records that new ones name do name themselves is not there: how a new one is
    // answered does not hang on it.
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET session_replication_role = replica")
                    .execute(connection)
                    .await
                    .map(|_| ())
            })
        })
        .connect(database.url())
        .await?;
    store_what_records_name(&pool).await?;
    let api = Api::over(Arc::new(SqlxPgExecutor::new(pool, None)));
    let (mut answered, mut filled_in, mut refused) = (0, 0, Vec::new());
    for (index, table) in pg_tables().iter().enumerate() {
        let name = table.table_name;
        let Some(path) = table
            .crud_api_path
            .filter(|_| !TABLES_WITHOUT_ROUTES.contains(&name))
        else {
            continue;
        };
        let id = Uuid::from_u128(0x5555_5555_5555_4555_8555_0000_0000_0000 + index as u128);
        let mut record = any_record(table, id, PROJECT, |column| !column.nullable);
        record.remove("_id");
        name_instead(&mut record, id, NAMED);
        for column in table.columns().iter().filter(|c| c.sql_type == "bytea") {
            record.insert(column.name.to_string(), json!("aGVsbG8="));
        }
        let body = json!({ "data": record }).to_string();
        let (status, answer) = api.ask(Method::POST, path, &body).await?;
        if status != StatusCode::OK {
            refused.push(format!("{name}: {answer}"));
            continue;
        }
        let read = DatabaseRequestType::Read;
        // The master key reads, and is answered, also what no permission lets anybody read, but
        // for secrets.
        let select: Map<String, Value> = table
            .columns()
            .iter()
            .filter(|column| {
                !effective_column_permissions(table, column, read).is_empty()
                    || (answer.get(column.name).is_some() && !column.is_kept_secret())
            })
            .map(|column| (column.name.to_string(), json!(true)))
            .collect();
        let uri = format!("{path}/{}/get-item", answer["_id"].as_str().ok_or("no id")?);
        let body = json!({ "select": select }).to_string();
        let (status, read) = api.ask(Method::POST, &uri, &body).await?;
        assert_eq!(status, StatusCode::OK, "{name}: {read}");
        let (answer, read) = (
            answer.as_object().ok_or("no record")?,
            read.as_object().ok_or("no record")?,
        );
        for (column, value) in read {
            assert_eq!(answer.get(column), Some(value), "{name}.{column}");
            filled_in += usize::from(!record.contains_key(column) && !value.is_null());
        }
        let told: BTreeSet<&str> = answer
            .keys()
            .map(String::as_str)
            .filter(|column| !read.contains_key(*column))
            .filter(|column| !ANSWERED_ONCE.contains(&(name, column)))
            .collect();
        assert!(
            told.is_empty(),
            "{name} answers {told:?}, which are secrets"
        );
        answered += 1;
    }
    assert!(answered > 600, "{answered} kinds, but for {refused:#?}");
    assert!(
        filled_in > 1_000,
        "{filled_in} fields the request did not name"
    );
    Ok(())
}
