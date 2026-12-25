//! A client generated from the description can read what the API sends: a record of every kind is
//! read through the API, and each value compared with what the description says of it. Over a real
//! database, since how PostgreSQL writes a value is half of the answer (`OU_TEST_PG_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use axum::body::Body;
use axum::Router;
use chrono::DateTime;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_codegen::{generate_openapi_spec, OpenApiBuildOptions};
use ou_db_pg::{is_virtual_column, PgServiceConfig, PlanType, SqlxPgExecutor};
use ou_schema_ir::{pg_tables, PgColumnDescriptor, PgTableDescriptor};
use ou_testkit::quote_pg_ident;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ADMIN: &str = "55555555-5555-4555-8555-555555555555";
/// The record of each table whose every field is filled in, and the one that has only what the
/// database asks for.
const FULL: &str = "66666666-6666-4666-8666-666666666666";
const SPARSE: &str = "77777777-7777-4777-8777-777777777777";

/// A value `column` may hold, as JSON that PostgreSQL reads.
fn value_for(column: &PgColumnDescriptor, id: &str) -> Value {
    if let Some(word) = column.allowed_values().first() {
        return json!(word);
    }
    match (column.sql_type, column.column_type.unwrap_or_default()) {
        // Words of a list the schema keeps beside its columns.
        (_, "Custom Field Type") => json!("Text"),
        (_, "Monitor Type") => json!("Website"),
        (_, "Workflow Status") => json!("Success"),
        ("uuid", _) | (_, "Object ID") => json!(id),
        ("timestamptz", _) => json!("2026-12-17T10:11:12.345Z"),
        ("boolean", _) => json!(true),
        ("int4" | "integer" | "smallint" | "bigint", _) => json!(7),
        ("decimal", _) => json!(7.5),
        ("bytea", _) => json!("\\x68656c6c6f"),
        ("jsonb", "Monitor Steps") => {
            json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } })
        }
        ("jsonb", _) => json!({ "key": "value" }),
        // Short, and another in each record: some are unique.
        _ => json!(&id[..6]),
    }
}

/// The record `id` of `table` in `PROJECT`: whole, or only what may not be empty.
fn record_of(table: &PgTableDescriptor, id: &str) -> Map<String, Value> {
    let columns = table.columns();
    let mut row: Map<String, Value> = columns
        .iter()
        // Worked out on every read, and stored nowhere.
        .filter(|column| !is_virtual_column(table.table_name, column.name))
        .filter(|column| column.name != "deletedAt" && (id == FULL || !column.nullable))
        .map(|column| (column.name.to_string(), value_for(column, id)))
        .collect();
    // The database asks for it, and OneUptime writes it.
    row.insert("version".to_string(), json!(1));
    if let Some(project) = table.tenant_column.filter(|column| *column != "_id") {
        row.insert(project.to_string(), json!(PROJECT));
    }
    if table.tenant_column == Some("_id") && id == FULL {
        row.insert("_id".to_string(), json!(PROJECT));
    }
    // The database lets no rule with conditions of its own be on under its old switch.
    if row.contains_key("criteria") && row.contains_key("isEnabled") {
        row.insert("isEnabled".to_string(), json!(false));
    }
    row
}

async fn store(pool: &PgPool, table: &str, row: &Map<String, Value>) -> Result<(), sqlx::Error> {
    let columns: Vec<String> = row.keys().map(|column| quote_pg_ident(column)).collect();
    let (table, columns) = (quote_pg_ident(table), columns.join(", "));
    let mut connection = pool.acquire().await?;
    // Without asking for the records each one names.
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    let sql = format!(
        "INSERT INTO {table} ({columns}) SELECT {columns} FROM jsonb_populate_record(NULL::{table}, $1)"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row.clone()))
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Whether a record could not be stored because another one has what only one may have.
fn is_taken(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation())
}

/// What a master admin sees of the project, who may read every field.
struct Api {
    app: Router,
    token: String,
}

impl Api {
    fn over(pool: PgPool) -> TestResult<Self> {
        let resolver = InMemoryAuthResolver::new("answers-as-described-secret");
        resolver.add_project(ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: ADMIN.to_string(),
            session_id: None,
            is_master_admin: true,
            exp: None,
        })?;
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool, None)),
            auth_resolver: Arc::new(resolver),
            service_config: PgServiceConfig::default(),
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Self { app, token })
    }

    async fn ask(&self, method: Method, path: &str, body: Value) -> TestResult<Value> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header("tenantid", PROJECT)
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let answer = self.app.clone().oneshot(request).await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        if status != StatusCode::OK {
            return Err(format!("{path}: {status} {}", String::from_utf8_lossy(&bytes)).into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
}

/// The description, and what an answer has that it does not say.
struct Reader<'a> {
    description: &'a Value,
    values_read: usize,
    wrong: Vec<String>,
}

impl<'a> Reader<'a> {
    fn answer_schema(&self, path: &str, method: &str) -> &'a Value {
        &self.description["paths"][path][method]["responses"]["200"]["content"]["application/json"]
            ["schema"]
    }

    fn compare(&mut self, schema: &Value, value: &Value, at: &str) {
        if let Some(name) = schema["$ref"].as_str() {
            let named = name
                .strip_prefix('#')
                .and_then(|pointer| self.description.pointer(pointer))
                .unwrap_or(&Value::Null);
            return self.compare(named, value, at);
        }
        self.values_read += 1;
        let types: Vec<&str> = match &schema["type"] {
            Value::String(one) => vec![one],
            Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
            // Any JSON, which the description says in a word of its own.
            _ if schema["x-oneuptime-type"] == "JSON" => return,
            _ => Vec::new(),
        };
        let fits = match value {
            Value::Null => schema["nullable"] == json!(true) || types.contains(&"null"),
            Value::Bool(_) => types.contains(&"boolean"),
            Value::Number(number) => {
                types.contains(&"number") || (types.contains(&"integer") && !number.is_f64())
            }
            Value::String(_) => types.contains(&"string"),
            Value::Array(_) => types.contains(&"array"),
            Value::Object(_) => types.contains(&"object"),
        };
        if !fits {
            let told = schema.get("type").unwrap_or(schema);
            self.wrong.push(format!("{at}: {value} is no {told}"));
            return;
        }
        let allowed = schema["enum"].as_array().filter(|_| !value.is_null());
        if allowed.is_some_and(|allowed| !allowed.contains(value)) {
            self.wrong
                .push(format!("{at}: {value} is none of {}", schema["enum"]));
        }
        match value {
            Value::String(text) => {
                let is_of_format = match schema["format"].as_str() {
                    Some("uuid") => Uuid::parse_str(text).is_ok(),
                    Some("date-time") => DateTime::parse_from_rfc3339(text).is_ok(),
                    _ => true,
                };
                if !is_of_format {
                    self.wrong
                        .push(format!("{at}: {value} is no {}", schema["format"]));
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.compare(&schema["items"], item, at);
                }
            }
            Value::Object(fields) => {
                let required = schema["required"].as_array().into_iter().flatten();
                for name in required.filter_map(Value::as_str) {
                    if !fields.contains_key(name) {
                        self.wrong.push(format!("{at}: has no {name}"));
                    }
                }
                for (name, field) in fields {
                    match schema["properties"].get(name) {
                        Some(schema) => self.compare(schema, field, &format!("{at}.{name}")),
                        None if schema["additionalProperties"] == json!(false) => {
                            self.wrong.push(format!("{at}: {name} is not described"));
                        }
                        None => {}
                    }
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_record_of_every_kind_is_answered_as_it_is_described() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let description = generate_openapi_spec(&OpenApiBuildOptions::default())?.document;
    let mut reader = Reader {
        description: &description,
        values_read: 0,
        wrong: Vec::new(),
    };
    for table in pg_tables() {
        for id in [FULL, SPARSE] {
            let stored = store(&pool, table.table_name, &record_of(table, id)).await;
            match stored {
                // A project has one record of some kinds: the whole one.
                Err(error) if id == SPARSE && is_taken(&error) => {}
                stored => stored.map_err(|error| format!("{}: {error}", table.table_name))?,
            }
        }
    }
    let api = Api::over(pool)?;

    let mut kinds_read = 0;
    let mut only_listed = Vec::new();
    for table in pg_tables() {
        let kind = table.table_name;
        let Some(base) = table.crud_api_path else {
            continue;
        };
        let selectable = &description["components"]["schemas"][format!("{kind}SelectSchema")];
        let Some(fields) = selectable["properties"].as_object() else {
            continue;
        };
        let every_field: Map<String, Value> = fields
            .keys()
            .map(|field| (field.clone(), json!(true)))
            .collect();
        let body = json!({ "select": every_field });

        let list = reader.answer_schema(&format!("{base}/get-list"), "post");
        let answer = api
            .ask(Method::POST, &format!("{base}/get-list"), body.clone())
            .await?;
        let records = answer["data"].as_array().ok_or("no list")?.clone();
        assert!(!records.is_empty(), "{kind} was not read");
        reader.compare(list, &answer, kind);

        kinds_read += 1;

        let item = reader.answer_schema(&format!("{base}/{{id}}/get-item"), "post");
        if item.is_null() {
            only_listed.push(kind);
            continue;
        }
        for record in &records {
            let id = record["_id"].as_str().ok_or("no id")?;
            let path = format!("{base}/{id}/get-item");
            let answer = api.ask(Method::POST, &path, body.clone()).await?;
            assert_eq!(answer["_id"], json!(id), "{kind}");
            reader.compare(item, &answer, kind);
        }
    }

    let made = api
        .ask(
            Method::POST,
            "/label",
            json!({ "data": { "name": "Production", "color": { "_type": "Color", "value": "#ff0000" } } }),
        )
        .await?;
    let id = made["_id"].as_str().ok_or("no id")?;
    reader.compare(reader.answer_schema("/label", "post"), &made, "Label made");
    let saved = api
        .ask(
            Method::PUT,
            &format!("/label/{id}"),
            json!({ "data": { "name": "Staging" } }),
        )
        .await?;
    reader.compare(
        reader.answer_schema("/label/{id}", "put"),
        &saved,
        "Label saved",
    );

    assert!(
        reader.wrong.is_empty(),
        "{} values are answered as another type than described:\n{}",
        reader.wrong.len(),
        reader.wrong.join("\n")
    );
    assert!(kinds_read > 400, "{kinds_read} kinds read");
    assert_eq!(
        only_listed,
        [
            "File",
            "User",
            "UserOnCallLog",
            "UserOnCallLogTimeline",
            "UserTotpAuth",
            "UserTwoFactorBackupCode",
            "UserWebAuthn",
        ]
    );
    assert!(reader.values_read > 40_000, "{} values", reader.values_read);
    Ok(())
}
