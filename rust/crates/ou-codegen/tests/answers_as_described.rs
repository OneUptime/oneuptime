//! A client generated from the description can read what the API sends, and ask what the
//! description says: a record of every kind is read through the API, and each value compared with
//! what the description says of it; every filter and every order it describes is sent. Over a real
//! database, since how PostgreSQL writes and compares a value is half of the answer
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use axum::body::Body;
use axum::Router;
use chrono::DateTime;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_codegen::{generate_openapi_spec, OpenApiBuildOptions};
use ou_db_ch::StatementGenerator;
use ou_db_pg::testing::{any_record, store_record, TestingError};
use ou_db_pg::{PgServiceConfig, PlanType, SqlxPgExecutor};
use ou_schema_ir::{ch_tables, pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
const ADMIN: &str = "55555555-5555-4555-8555-555555555555";
/// The record of each table whose every field is filled in, and the one that has only what the
/// database asks for.
const FULL: Uuid = Uuid::from_u128(0x66666666_6666_4666_8666_666666666666);
const SPARSE: Uuid = Uuid::from_u128(0x77777777_7777_4777_8777_777777777777);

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
            .header("tenantid", PROJECT.to_string())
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
            let mut record =
                any_record(table, id, PROJECT, |column| id == FULL || !column.nullable);
            if table.tenant_column == Some("_id") && id == FULL {
                record.insert("_id".to_string(), json!(PROJECT));
            }
            match store_record(&pool, table.table_name, &record).await {
                // A project has one record of some kinds: the whole one.
                Err(TestingError::Sqlx(error)) if id == SPARSE && is_taken(&error) => {}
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

/// What a client may send where `schema` stands: one of each form it describes.
fn ways_to_send(description: &Value, schema: &Value) -> Vec<Value> {
    let ways_of = |schema: &Value| ways_to_send(description, schema);
    if let Some(name) = schema["$ref"].as_str() {
        let named = name
            .strip_prefix('#')
            .and_then(|pointer| description.pointer(pointer));
        return named.map(ways_of).unwrap_or_default();
    }
    if let Some(forms) = schema["anyOf"].as_array() {
        return forms.iter().flat_map(ways_of).collect();
    }
    if let Some(allowed) = schema["enum"].as_array() {
        return allowed.clone();
    }
    match (schema["type"].as_str(), schema["format"].as_str()) {
        (Some("string"), Some("uuid")) => vec![json!(PROJECT)],
        (Some("string"), Some("date-time")) => vec![json!("2026-01-01T00:00:00.000Z")],
        // Digits, which are a text and a number too.
        (Some("string"), _) => vec![json!("10")],
        (Some("number" | "integer"), _) => vec![json!(10)],
        (Some("boolean"), _) => vec![json!(true)],
        (Some("array"), _) => {
            let entries = ways_of(&schema["items"]).into_iter();
            entries.map(|entry| json!([entry])).collect()
        }
        (Some("object"), _) => {
            let Some(fields) = schema["properties"].as_object() else {
                let values = ways_of(&schema["additionalProperties"]).into_iter();
                return values.map(|value| json!({ "any key": value })).collect();
            };
            let fields: Vec<(&String, Vec<Value>)> = fields
                .iter()
                .map(|(name, field)| (name, ways_of(field)))
                .collect();
            let most = fields.iter().map(|(_, ways)| ways.len()).max().unwrap_or(0);
            let way = |at: usize| -> Value {
                let field = |(name, ways): &(&String, Vec<Value>)| {
                    let value = ways.get(at).or_else(|| ways.last())?;
                    Some(((*name).clone(), value.clone()))
                };
                fields
                    .iter()
                    .filter_map(field)
                    .collect::<Map<_, _>>()
                    .into()
            };
            (0..most).map(way).collect()
        }
        _ => Vec::new(),
    }
}

/// How PostgreSQL holds what `field` of `table` is compared with: a filter is sent once for each.
fn is_held_as(table: &PgTableDescriptor, field: &str) -> String {
    let column = table.find_column(field);
    column.map_or_else(String::new, |column| {
        format!("{:?} {}", column.column_type, column.sql_type)
    })
}

/// The API takes every filter and every order the description has, on a field of each type.
#[tokio::test]
async fn the_api_takes_the_filters_and_the_orders_it_describes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let description = generate_openapi_spec(&OpenApiBuildOptions::default())?.document;
    let schemas = &description["components"]["schemas"];
    let api = Api::over(pool)?;
    let mut sent = BTreeSet::new();
    let mut asked = 0;
    let mut wrong = Vec::new();
    for table in pg_tables() {
        let kind = table.table_name;
        let Some(base) = table.crud_api_path else {
            continue;
        };
        for (part, schema) in [("query", "QuerySchema"), ("sort", "SortSchema")] {
            let fields = schemas[format!("{kind}{schema}")]["properties"].as_object();
            for (field, described) in fields.into_iter().flatten() {
                let as_named = described["$ref"].as_str().unwrap_or_default();
                // The orders by a related record are a schema for each table: one says enough.
                let by_name = as_named.contains("RelationSort");
                let what = if by_name { "a relation" } else { as_named };
                if !sent.insert(format!("{part} {what} {}", is_held_as(table, field))) {
                    continue;
                }
                for way in ways_to_send(&description, described) {
                    asked += 1;
                    let body = json!({ "select": { "_id": true }, part: { field: way } });
                    let path = format!("{base}/get-list");
                    if let Err(refused) = api.ask(Method::POST, &path, body).await {
                        wrong.push(format!("{kind}.{field} {way}: {refused}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(asked > 250, "{asked} asked");
    Ok(())
}

/// Every filter the description has for a field of telemetry is one the API builds a statement of.
#[test]
fn a_telemetry_field_takes_the_filters_it_is_described_with() -> TestResult {
    let description = generate_openapi_spec(&OpenApiBuildOptions::default())?.document;
    let mut asked = 0;
    let mut wrong = Vec::new();
    for table in ch_tables() {
        let query = format!("{}QuerySchema", table.table_name);
        let fields = description["components"]["schemas"][query]["properties"].as_object();
        let generator = StatementGenerator::new(table, "oneuptime");
        for (field, described) in fields.into_iter().flatten() {
            for way in ways_to_send(&description, described) {
                asked += 1;
                let filter = Map::from_iter([(field.clone(), way.clone())]);
                match generator.to_where_statement(&filter, None) {
                    Ok(statement) if !statement.is_empty() => {}
                    answer => wrong.push(format!(
                        "{}.{field} {way}: {:?}",
                        table.table_name,
                        answer.map(|statement| statement.sql)
                    )),
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(asked > 1000, "{asked} asked");
    Ok(())
}
