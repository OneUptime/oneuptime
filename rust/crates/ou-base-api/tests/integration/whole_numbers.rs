//! A whole number is one however a program writes it. In Python `600 / 60` is `10.0`, and other
//! languages write a decimal number that happens to be whole the same way (#17266).

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::router::TABLES_WITHOUT_ROUTES;
use ou_base_api::{BaseApiConfig, BaseApiRouter, InMemoryAuthResolver};
use ou_db_pg::rbac::effective_column_permissions;
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{
    DatabaseRequestType, InMemoryPgExecutor, PgExecutor, PgServiceConfig, SqlxPgExecutor,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgColumnDescriptor};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const RECORD: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6666);
const MASTER_KEY: Uuid = Uuid::from_u128(0x7777_7777_7777_4777_8777_7777_7777_7777);

/// The API over `executor`, asked with the instance's master key.
struct Api(Router);

impl Api {
    fn over(executor: Arc<dyn PgExecutor>) -> Self {
        let resolver = InMemoryAuthResolver::new("whole-numbers-secret");
        resolver.set_master_api_key(MASTER_KEY, Some(Uuid::nil().to_string()));
        Self(BaseApiRouter::build(BaseApiConfig {
            executor,
            auth_resolver: Arc::new(resolver),
            service_config: PgServiceConfig::default(),
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        }))
    }

    /// `body` as it is written: `10.0` is not `10` yet.
    async fn ask(&self, method: Method, path: &str, body: &str) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("apikey", MASTER_KEY.to_string())
            .body(Body::from(body.to_string()))?;
        let answer = self.0.clone().oneshot(request).await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, answer))
    }
}

fn holds_whole_numbers(column: &PgColumnDescriptor) -> bool {
    matches!(column.sql_type, "integer" | "int4" | "smallint" | "bigint")
}

/// Every setting that is a whole number, of every kind of record, is saved as one, whether a
/// program writes it as `9` or as `9.0`, on a create and on an update.
#[tokio::test]
async fn every_whole_number_a_client_may_write_is_taken_as_a_decimal_one_too() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let api = Api::over(exec.clone());
    let (mut changed, mut created) = (0, 0);
    for table in pg_tables() {
        let name = table.table_name;
        let Some(path) = table
            .crud_api_path
            .filter(|_| !TABLES_WITHOUT_ROUTES.contains(&name))
        else {
            continue;
        };
        let row = any_record(table, RECORD, PROJECT, |column| !column.nullable);
        exec.seed_row(name, row.clone());
        for column in table.columns().iter().filter(|c| holds_whole_numbers(c)) {
            let may_set =
                |request| !effective_column_permissions(table, column, request).is_empty();
            if may_set(DatabaseRequestType::Update) {
                let uri = format!("{path}/{RECORD}");
                let body = format!(r#"{{ "data": {{ "{}": 9.0 }} }}"#, column.name);
                let (status, answer) = api.ask(Method::PUT, &uri, &body).await?;
                assert_eq!(status, StatusCode::OK, "{name} {}: {answer}", column.name);
                let stored = exec.all_rows(name).remove(0);
                assert_eq!(stored[column.name], json!(9), "{name} {}", column.name);
                changed += 1;
            }
            if may_set(DatabaseRequestType::Create) {
                let mut record = row.clone();
                record.remove("_id");
                record.insert(column.name.to_string(), json!(9));
                let whole = Value::Object(record.clone());
                record.insert(column.name.to_string(), json!(9.0));
                let decimal = Value::Object(record);
                let mut answers = Vec::new();
                for data in [whole, decimal] {
                    let before = exec.all_rows(name).len();
                    let body = json!({ "data": data }).to_string();
                    let (status, answer) = api.ask(Method::POST, path, &body).await?;
                    let stored = exec.all_rows(name).split_off(before);
                    let is_whole = stored.iter().all(|row| row[column.name].is_i64());
                    assert!(is_whole, "{name} {}: {stored:?}", column.name);
                    created += stored.len();
                    answers.push((status, answer["error"].clone()));
                }
                assert_eq!(answers[0], answers[1], "{name} {}", column.name);
            }
        }
    }
    assert!(changed > 300, "{changed} settings changed");
    assert!(created > 300, "{created} records created");
    Ok(())
}

/// A filter, an operator and a typed number are read the same. A number with a fraction is still
/// refused where a whole one is asked for, and told so.
#[tokio::test]
async fn a_whole_number_is_one_in_a_filter_and_in_a_typed_value() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let table = find_pg_table("Host").ok_or("no hosts")?;
    let mut row = any_record(table, RECORD, PROJECT, |column| !column.nullable);
    row.insert("cpuCores".to_string(), json!(4));
    store_record(&pool, "Host", &row).await?;
    let api = Api::over(Arc::new(SqlxPgExecutor::new(pool, None)));
    for filter in [
        "4.0",
        "4e0",
        r#"{ "_type": "EqualTo", "value": 4.0 }"#,
        r#"{ "_type": "GreaterThan", "value": 3.0 }"#,
        r#"{ "_type": "Includes", "value": [4.0, 6.0] }"#,
        r#"{ "_type": "PositiveNumber", "value": 4.0 }"#,
        r#"{ "_type": "Port", "value": 4.0 }"#,
    ] {
        let body = format!(
            r#"{{ "query": {{ "cpuCores": {filter} }}, "select": {{ "cpuCores": true }} }}"#
        );
        let (status, answer) = api.ask(Method::POST, "/host/get-list", &body).await?;
        assert_eq!(status, StatusCode::OK, "{filter}: {answer}");
        assert_eq!(
            answer["data"][0]["cpuCores"],
            json!(4),
            "{filter}: {answer}"
        );
    }

    let host = format!("/host/{RECORD}");
    for (sent, refusal) in [
        ("10.5", "cpuCores must be a whole number."),
        (r#""many""#, "cpuCores must be a whole number."),
        ("1e30", "cpuCores is too large a number."),
        (
            r#"{ "_type": "PositiveNumber", "value": 10.5 }"#,
            "Invalid wire payload: invalid wire payload for PositiveNumber: expected a whole number in 'value'",
        ),
    ] {
        let body = format!(r#"{{ "data": {{ "cpuCores": {sent} }} }}"#);
        let (status, answer) = api.ask(Method::PUT, &host, &body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{sent}: {answer}");
        assert_eq!(answer["error"], json!(refusal), "{sent}");
    }
    let (status, answer) = api
        .ask(Method::PUT, &host, r#"{ "data": { "cpuCores": 1e1 } }"#)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let body = r#"{ "select": { "cpuCores": true } }"#;
    let (_, answer) = api.ask(Method::POST, "/host/get-list", body).await?;
    assert_eq!(answer["data"][0]["cpuCores"], json!(10), "{answer}");
    Ok(())
}
