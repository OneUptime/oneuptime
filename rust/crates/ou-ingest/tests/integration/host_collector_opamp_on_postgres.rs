//! A host added with the install command gets its collector config and reports it running,
//! through the real OpAMP route (`POST /opamp/v1`) on the test PostgreSQL.
//!
//! The supervisor's messages are written, and OneUptime's answers read, from the upstream
//! OpAMP protocol files (`fixtures/opamp/opamp.proto` and `anyvalue.proto`, the files Node
//! decoded with): every field is found by its name in them, so an answer with a field at the
//! wrong number, of the wrong type, or not in `ServerToAgent` at all, fails here.

use super::otlp_service::Pipeline;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_ingest::auth::{
    BasicJwtOidcVerifier, InMemoryTelemetryKeyStore, MemoryIngestBuffer, SheddingController,
    TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::host_collector::defaults::{default_host_collector_config, UNKNOWN_HOST_FEATURES};
use ou_ingest::host_collector::opamp::HOST_COLLECTOR_OPAMP_SETTINGS_YAML;
use ou_ingest::host_collector::HostCollectorOsType;
use ou_ingest::secondary;
use ou_ingest::wire::ProtoWriter;
use ou_model_hooks::resource_rules::testing::{link, ruled, seed};
use ou_telemetry::auth::{TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType};
use ou_telemetry::otlp_http::build_otlp_http_router;
use ou_telemetry::service_resolution::PgTelemetryServiceStore;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "host-collector-opamp-secret";

/// What the opampsupervisor says it can do: ReportsStatus, AcceptsRemoteConfig,
/// ReportsEffectiveConfig, ReportsHealth, ReportsRemoteConfig and ReportsHeartbeat.
const SUPERVISOR_CAPABILITIES: u64 = 0x1 | 0x2 | 0x4 | 0x800 | 0x1000 | 0x2000;
const APPLIED: u64 = 1;
const APPLYING: u64 = 2;
const FAILED: u64 = 3;

// ---------------------------------------------------------------------------------------------
// The protocol, from the .proto files.
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum FieldType {
    Named(String),
    Map(String, String),
}

#[derive(Debug, Clone)]
struct Field {
    name: String,
    number: u32,
    ty: FieldType,
    repeated: bool,
}

#[derive(Debug, Default)]
struct Schema {
    messages: HashMap<String, Vec<Field>>,
    enums: HashSet<String>,
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or_default();
        let mut current = String::new();
        for ch in line.chars() {
            if ch.is_whitespace() || "{};=<>,[]()".contains(ch) {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                if !ch.is_whitespace() {
                    tokens.push(ch.to_string());
                }
            } else {
                current.push(ch);
            }
        }
        if !current.is_empty() {
            tokens.push(current);
        }
    }
    tokens
}

fn token(tokens: &[String], at: usize) -> TestResult<&str> {
    Ok(tokens
        .get(at)
        .map(String::as_str)
        .ok_or("the .proto ends early")?)
}

fn skip_past(tokens: &[String], at: &mut usize, end: &str) -> TestResult {
    while token(tokens, *at)? != end {
        *at += 1;
    }
    *at += 1;
    Ok(())
}

fn simple_name(name: &str) -> String {
    name.rsplit('.').next().unwrap_or(name).to_string()
}

/// The messages (with their fields) and enums of a .proto file's body, up to its `}`.
fn parse_body(
    tokens: &[String],
    at: &mut usize,
    message: Option<&str>,
    schema: &mut Schema,
) -> TestResult {
    while *at < tokens.len() {
        match token(tokens, *at)? {
            "}" => {
                *at += 1;
                return Ok(());
            }
            ";" => *at += 1,
            "syntax" | "package" | "import" | "option" | "reserved" => {
                skip_past(tokens, at, ";")?;
            }
            "message" => {
                let name = token(tokens, *at + 1)?.to_string();
                *at += 3;
                schema.messages.entry(name.clone()).or_default();
                parse_body(tokens, at, Some(&name), schema)?;
            }
            "enum" => {
                schema.enums.insert(token(tokens, *at + 1)?.to_string());
                skip_past(tokens, at, "}")?;
            }
            "oneof" => {
                *at += 3;
                parse_body(tokens, at, message, schema)?;
            }
            first => {
                let owner = message.ok_or("a field outside a message")?;
                let repeated = first == "repeated";
                if first == "repeated" || first == "optional" {
                    *at += 1;
                }
                let ty = if token(tokens, *at)? == "map" {
                    let key = token(tokens, *at + 2)?.to_string();
                    let value = simple_name(token(tokens, *at + 4)?);
                    *at += 6;
                    FieldType::Map(key, value)
                } else {
                    let ty = simple_name(token(tokens, *at)?);
                    *at += 1;
                    FieldType::Named(ty)
                };
                let name = token(tokens, *at)?.to_string();
                let number: u32 = token(tokens, *at + 2)?.parse()?;
                skip_past(tokens, at, ";")?;
                schema
                    .messages
                    .entry(owner.to_string())
                    .or_default()
                    .push(Field {
                        name,
                        number,
                        ty,
                        repeated,
                    });
            }
        }
    }
    Ok(())
}

fn opamp_schema() -> TestResult<Schema> {
    let mut schema = Schema::default();
    for text in [
        include_str!("../fixtures/opamp/anyvalue.proto"),
        include_str!("../fixtures/opamp/opamp.proto"),
    ] {
        let tokens = tokenize(text);
        let mut at = 0;
        parse_body(&tokens, &mut at, None, &mut schema)?;
    }
    Ok(schema)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Varint,
    Bool,
    Fixed64,
    Fixed32,
    Text,
    Bytes,
    Message,
}

impl Schema {
    fn kind(&self, ty: &str) -> TestResult<Kind> {
        Ok(match ty {
            "int32" | "int64" | "uint32" | "uint64" | "sint32" | "sint64" => Kind::Varint,
            "bool" => Kind::Bool,
            "fixed64" | "sfixed64" | "double" => Kind::Fixed64,
            "fixed32" | "sfixed32" | "float" => Kind::Fixed32,
            "string" => Kind::Text,
            "bytes" => Kind::Bytes,
            other if self.enums.contains(other) => Kind::Varint,
            other if self.messages.contains_key(other) => Kind::Message,
            other => return Err(format!("no type {other} in opamp.proto").into()),
        })
    }

    fn fields(&self, message: &str) -> TestResult<&Vec<Field>> {
        Ok(self
            .messages
            .get(message)
            .ok_or_else(|| format!("no message {message} in opamp.proto"))?)
    }

    /// `value` (an object of field names) as the bytes of `message`. Bytes are written as hex.
    fn encode(&self, message: &str, value: &Value) -> TestResult<Vec<u8>> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("{message} must be an object"))?;
        let fields = self.fields(message)?;
        let mut named: Vec<(&Field, &Value)> = Vec::new();
        for (name, value) in object {
            let field = fields
                .iter()
                .find(|f| &f.name == name)
                .ok_or_else(|| format!("no field {name} in {message}"))?;
            named.push((field, value));
        }
        named.sort_by_key(|(field, _)| field.number);
        let mut writer = ProtoWriter::new();
        for (field, value) in named {
            match &field.ty {
                FieldType::Map(key, entry_type) => {
                    let entries = value.as_object().ok_or("a map must be an object")?;
                    for (entry_key, entry_value) in entries {
                        let mut entry = ProtoWriter::new();
                        self.write_value(&mut entry, 1, key, &json!(entry_key))?;
                        self.write_value(&mut entry, 2, entry_type, entry_value)?;
                        writer.write_bytes_field(field.number, &entry.into_bytes());
                    }
                }
                FieldType::Named(ty) if field.repeated => {
                    for item in value
                        .as_array()
                        .ok_or("a repeated field must be an array")?
                    {
                        self.write_value(&mut writer, field.number, ty, item)?;
                    }
                }
                FieldType::Named(ty) => self.write_value(&mut writer, field.number, ty, value)?,
            }
        }
        Ok(writer.into_bytes())
    }

    fn write_value(
        &self,
        writer: &mut ProtoWriter,
        number: u32,
        ty: &str,
        value: &Value,
    ) -> TestResult {
        match self.kind(ty)? {
            Kind::Varint => {
                writer.write_varint_field(number, value.as_u64().ok_or("not a number")?);
            }
            Kind::Bool => writer.write_varint_field(number, u64::from(value == &json!(true))),
            Kind::Text => writer.write_string_field(number, value.as_str().ok_or("not text")?),
            Kind::Bytes => {
                writer.write_bytes_field(number, &hex::decode(value.as_str().ok_or("not hex")?)?);
            }
            Kind::Message => writer.write_bytes_field(number, &self.encode(ty, value)?),
            Kind::Fixed64 | Kind::Fixed32 => {
                return Err(format!("{ty} is not written by these tests").into());
            }
        }
        Ok(())
    }

    /// The bytes of `message` as an object of field names; bytes read as hex. Refuses a field
    /// the message does not have, a field of the wrong wire type, and a field given twice.
    fn decode(&self, message: &str, bytes: &[u8]) -> TestResult<Value> {
        let fields = self.fields(message)?;
        let mut object = Map::new();
        let mut at = 0usize;
        while at < bytes.len() {
            let key = read_varint(bytes, &mut at)?;
            let number = u32::try_from(key >> 3)?;
            let wire_type = key & 7;
            let field = fields.iter().find(|f| f.number == number).ok_or_else(|| {
                format!("{message} has no field {number}, which the answer carries")
            })?;
            let (kind, ty) = match &field.ty {
                FieldType::Map(_, _) => (Kind::Message, String::new()),
                FieldType::Named(ty) => (self.kind(ty)?, ty.clone()),
            };
            let expected_wire_type = match kind {
                Kind::Varint | Kind::Bool => 0,
                Kind::Fixed64 => 1,
                Kind::Fixed32 => 5,
                Kind::Text | Kind::Bytes | Kind::Message => 2,
            };
            if wire_type != expected_wire_type {
                return Err(format!(
                    "{message}.{} is sent with wire type {wire_type}, not {expected_wire_type}",
                    field.name
                )
                .into());
            }
            let value = match kind {
                Kind::Varint => json!(read_varint(bytes, &mut at)?),
                Kind::Bool => json!(read_varint(bytes, &mut at)? != 0),
                Kind::Fixed64 => {
                    let raw: [u8; 8] = bytes.get(at..at + 8).ok_or("short fixed64")?.try_into()?;
                    at += 8;
                    json!(u64::from_le_bytes(raw))
                }
                Kind::Fixed32 => {
                    let raw: [u8; 4] = bytes.get(at..at + 4).ok_or("short fixed32")?.try_into()?;
                    at += 4;
                    json!(u32::from_le_bytes(raw))
                }
                Kind::Text | Kind::Bytes | Kind::Message => {
                    let length = usize::try_from(read_varint(bytes, &mut at)?)?;
                    let inner = bytes.get(at..at + length).ok_or("short field")?;
                    at += length;
                    match (&field.ty, kind) {
                        (FieldType::Map(key_type, value_type), _) => {
                            let entry = self.decode_map_entry(key_type, value_type, inner)?;
                            let map = object
                                .entry(field.name.clone())
                                .or_insert_with(|| json!({}))
                                .as_object_mut()
                                .ok_or("map")?;
                            map.extend(entry);
                            continue;
                        }
                        (_, Kind::Text) => json!(std::str::from_utf8(inner)?),
                        (_, Kind::Bytes) => json!(hex::encode(inner)),
                        _ => self.decode(&ty, inner)?,
                    }
                }
            };
            if field.repeated {
                object
                    .entry(field.name.clone())
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .ok_or("repeated")?
                    .push(value);
            } else if object.insert(field.name.clone(), value).is_some() {
                return Err(format!("{message}.{} is given twice", field.name).into());
            }
        }
        Ok(Value::Object(object))
    }

    fn decode_map_entry(
        &self,
        key_type: &str,
        value_type: &str,
        bytes: &[u8],
    ) -> TestResult<Map<String, Value>> {
        let entry_name = "__entry";
        let mut schema = Schema {
            messages: self.messages.clone(),
            enums: self.enums.clone(),
        };
        schema.messages.insert(
            entry_name.to_string(),
            vec![
                Field {
                    name: "key".to_string(),
                    number: 1,
                    ty: FieldType::Named(key_type.to_string()),
                    repeated: false,
                },
                Field {
                    name: "value".to_string(),
                    number: 2,
                    ty: FieldType::Named(value_type.to_string()),
                    repeated: false,
                },
            ],
        );
        let entry = schema.decode(entry_name, bytes)?;
        let key = entry
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let value = entry.get("value").cloned().unwrap_or(json!({}));
        Ok(Map::from_iter([(key, value)]))
    }
}

fn read_varint(bytes: &[u8], at: &mut usize) -> TestResult<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(*at).ok_or("short varint")?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err("varint too long".into())
}

#[test]
fn the_protocol_files_hold_the_messages_these_tests_speak() -> TestResult {
    let schema = opamp_schema()?;
    let numbers = |message: &str| -> TestResult<Vec<(String, u32)>> {
        Ok(schema
            .fields(message)?
            .iter()
            .map(|f| (f.name.clone(), f.number))
            .collect())
    };
    assert!(numbers("ServerToAgent")?.contains(&("remote_config".to_string(), 3)));
    assert!(numbers("ServerToAgent")?.contains(&("capabilities".to_string(), 7)));
    assert!(numbers("AgentToServer")?.contains(&("health".to_string(), 5)));
    assert!(numbers("AgentToServer")?.contains(&("remote_config_status".to_string(), 7)));
    assert!(numbers("AnyValue")?.contains(&("string_value".to_string(), 1)));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The supervisor's side.
// ---------------------------------------------------------------------------------------------

struct Host {
    app: Router,
    pool: PgPool,
    project_id: Uuid,
    schema: Schema,
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The hash OneUptime sends a config with: of the settings file it adds and the config's own
/// hash (`getHostCollectorSentConfigHash`).
fn sent_hash(config_hash: &str) -> String {
    sha256_hex(&format!(
        "{HOST_COLLECTOR_OPAMP_SETTINGS_YAML}\n{config_hash}"
    ))
}

fn attributes(pairs: &[(&str, &str)]) -> Value {
    Value::Array(
        pairs
            .iter()
            .map(|(key, value)| json!({ "key": key, "value": { "string_value": value } }))
            .collect(),
    )
}

fn description(non_identifying: &[(&str, &str)]) -> Value {
    json!({
        "identifying_attributes": attributes(&[
            ("service.name", "io.opentelemetry.collector"),
            ("service.version", "0.120.0"),
        ]),
        "non_identifying_attributes": attributes(non_identifying),
    })
}

fn status(hash: &str, code: u64, error: Option<&str>) -> Value {
    let mut status = json!({ "last_remote_config_hash": hash, "status": code });
    if let (Some(error), Some(object)) = (error, status.as_object_mut()) {
        object.insert("error_message".to_string(), json!(error));
    }
    status
}

/// The YAML of a file of the config an answer sends.
fn sent_file(answer: &Value, name: &str) -> TestResult<String> {
    let body = answer["remote_config"]["config"]["config_map"][name]["body"]
        .as_str()
        .ok_or_else(|| format!("the answer sends no {name:?} file: {answer}"))?;
    Ok(String::from_utf8(hex::decode(body)?)?)
}

impl Host {
    async fn new() -> TestResult<Option<(ou_testkit::TestPgDatabase, Self)>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Hosts', $2)"#,
        )
        .bind(project_id)
        .bind(format!("hosts-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        let keys = Arc::new(InMemoryTelemetryKeyStore::new());
        keys.upsert_key(TelemetryKeyPolicy::server(
            Uuid::new_v4().to_string(),
            project_id.to_string(),
            SECRET,
        ));
        let state = TelemetryState::postgres(
            keys,
            Arc::new(MemoryIngestBuffer::new()),
            pool.clone(),
            Arc::new(LocalCacheBackend::new(1_000)),
            Arc::new(BasicJwtOidcVerifier::new()),
            Arc::new(SheddingController::new()),
        );
        Ok(Some((
            db,
            Self {
                app: secondary::router(state),
                pool,
                project_id,
                schema: opamp_schema()?,
            },
        )))
    }

    async fn post(&self, body: Vec<u8>) -> TestResult<(StatusCode, Value)> {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/opamp/v1")
                    .header("x-oneuptime-token", SECRET)
                    .header(header::CONTENT_TYPE, "application/x-protobuf")
                    .body(Body::from(body))?,
            )
            .await?;
        let status = response.status();
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/x-protobuf")
        );
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
        Ok((status, self.schema.decode("ServerToAgent", &bytes)?))
    }

    /// Sends an `AgentToServer` and reads the answer, which must be a 200.
    async fn send(&self, message: Value) -> TestResult<Value> {
        let (status, answer) = self
            .post(self.schema.encode("AgentToServer", &message)?)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["capabilities"], json!(0x23), "{answer}");
        Ok(answer)
    }

    async fn host(&self, identifier: &str) -> TestResult<sqlx::postgres::PgRow> {
        Ok(sqlx::query(
            r#"SELECT _id, name, "osType", "hostArch", "agentVersion", "collectorInstanceUid",
                      "collectorRegisteredAt", "collectorLastContactAt", "collectorConfigId",
                      "isCollectorConfigPinned", "collectorConfigVersionId", "collectorConfigHash",
                      "collectorConfigStatus", "collectorFailedConfigHash", "collectorConfigError",
                      "isCollectorHealthy", "collectorHealthError", "collectorHostFeatures",
                      "lastSeenAt", "otelCollectorStatus"
                 FROM "Host" WHERE "projectId" = $1 AND "hostIdentifier" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(identifier)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn add_config(
        &self,
        name: &str,
        os_type: &str,
        order: i32,
        yaml: &str,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "HostCollectorConfig"
                 ("_id", "version", "projectId", "name", "osType", "order", "configYaml", "configHash", "currentVersionNumber")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 1)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(name)
        .bind(os_type)
        .bind(order)
        .bind(yaml)
        .bind(sha256_hex(yaml))
        .execute(&self.pool)
        .await?;
        self.add_version(id, 1, yaml).await?;
        Ok(id)
    }

    async fn add_version(&self, config_id: Uuid, number: i32, yaml: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "HostCollectorConfigVersion"
                 ("_id", "version", "projectId", "hostCollectorConfigId", "versionNumber", "configYaml", "configHash", "changeNote")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Changed')"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(config_id)
        .bind(number)
        .bind(yaml)
        .bind(sha256_hex(yaml))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }
}

/// The lines of the feed of the host `host_id`: what each is, and what it says.
async fn feed_of(pool: &PgPool, host_id: Uuid) -> TestResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        r#"SELECT "hostFeedEventType", "feedInfoInMarkdown" FROM "HostFeed" WHERE "hostId" = $1 ORDER BY "postedAt""#,
    )
    .bind(host_id)
    .fetch_all(pool)
    .await?)
}

fn text(row: &sqlx::postgres::PgRow, column: &str) -> TestResult<Option<String>> {
    Ok(row.try_get::<Option<String>, _>(column)?)
}

// ---------------------------------------------------------------------------------------------
// The life of a host.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_host_added_with_the_install_command_gets_its_config_and_reports_it() -> TestResult {
    let Some((_db, host)) = Host::new().await? else {
        return Ok(());
    };
    let uid = Uuid::new_v4();
    let uid_hex = hex::encode(uid.as_bytes());
    let installed = description(&[
        ("host.name", "Web-01"),
        ("os.type", "linux"),
        ("host.arch", "amd64"),
        ("oneuptime.host.journald", "true"),
        ("oneuptime.host.systemd", "true"),
        ("oneuptime.label.env", "production"),
    ]);

    // 1. The supervisor's first message: the host is filed under its name, and sent
    //    OneUptime's default for a Linux host with a journal and systemd - the config CI
    //    runs `otelcol validate` on - with the settings file, its hash, and the poll interval.
    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 0,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "agent_description": installed,
        }))
        .await?;
    let default_yaml =
        include_str!("../../src/host_collector/defaults/linux-journald-systemd.yaml");
    assert_eq!(answer["instance_uid"], json!(uid_hex));
    assert_eq!(sent_file(&answer, "")?, default_yaml);
    assert!(default_yaml.contains("endpoint: ${env:ONEUPTIME_URL}/otlp"));
    assert!(default_yaml.contains("x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}"));
    assert_eq!(
        sent_file(&answer, "oneuptime-opamp.yaml")?,
        HOST_COLLECTOR_OPAMP_SETTINGS_YAML
    );
    assert_eq!(
        answer["remote_config"]["config"]["config_map"][""]["content_type"],
        json!("text/yaml")
    );
    let default_sent = sent_hash(&sha256_hex(default_yaml));
    assert_eq!(answer["remote_config"]["config_hash"], json!(default_sent));
    assert_eq!(default_sent.len(), 64, "a 32-byte hash");
    assert_eq!(
        answer["connection_settings"]["opamp"]["heartbeat_interval_seconds"],
        json!(120)
    );
    assert_eq!(
        answer["connection_settings"]["hash"],
        json!(sha256_hex("opamp.heartbeat_interval_seconds=120"))
    );
    assert!(answer.get("flags").is_none() && answer.get("error_response").is_none());

    let row = host.host("web-01").await?;
    let host_id: Uuid = row.try_get("_id")?;
    // Its feed says how it came, as Node's `HostService` wrote it when the collector made one.
    let told = feed_of(&host.pool, host_id).await?;
    let first = told
        .first()
        .map(|(kind, line)| (kind.as_str(), line.as_str()));
    assert!(
        told.len() == 1
            && first.is_some_and(|(kind, line)| kind == "HostCreated"
                && line.starts_with("🤖 [Host web-01](")
                && line.ends_with(&format!("/host/{host_id}) was created automatically by OneUptime the first time telemetry for it arrived."))),
        "{told:?}"
    );
    assert_eq!(text(&row, "name")?.as_deref(), Some("web-01"));
    assert_eq!(text(&row, "osType")?.as_deref(), Some("linux"));
    assert_eq!(text(&row, "hostArch")?.as_deref(), Some("amd64"));
    assert_eq!(text(&row, "agentVersion")?.as_deref(), Some("0.120.0"));
    assert_eq!(
        text(&row, "collectorInstanceUid")?,
        Some(uid.hyphenated().to_string())
    );
    assert_eq!(
        text(&row, "collectorHostFeatures")?.as_deref(),
        Some("journald,systemd")
    );
    assert_eq!(
        text(&row, "collectorConfigStatus")?.as_deref(),
        Some("waiting")
    );
    assert_eq!(text(&row, "collectorConfigHash")?, None);
    assert!(row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("collectorRegisteredAt")?
        .is_some());
    assert!(row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("collectorLastContactAt")?
        .is_some());
    // Polls are not telemetry: the host is not "seen" or "connected" until its data arrives.
    assert!(row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("lastSeenAt")?
        .is_none());
    assert_ne!(
        text(&row, "otelCollectorStatus")?.as_deref(),
        Some("connected")
    );
    let label_id: Uuid = sqlx::query_scalar(
        r#"SELECT l._id FROM "Label" l JOIN "HostLabel" hl ON hl."labelId" = l._id
            WHERE hl."hostId" = $1 AND l.name = 'env:production'"#,
    )
    .bind(host_id)
    .fetch_one(&host.pool)
    .await?;

    // 2. Applying it, then running it healthy: nothing is sent again.
    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 1,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "remote_config_status": status(&default_sent, APPLYING, None),
        }))
        .await?;
    assert!(answer.get("remote_config").is_none(), "{answer}");
    let row = host.host("web-01").await?;
    assert_eq!(
        text(&row, "collectorConfigStatus")?.as_deref(),
        Some("applying")
    );
    assert_eq!(
        text(&row, "collectorConfigHash")?,
        Some(default_sent.clone())
    );

    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 2,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "remote_config_status": status(&default_sent, APPLIED, None),
            "health": { "healthy": true },
        }))
        .await?;
    assert!(answer.get("remote_config").is_none(), "{answer}");
    let row = host.host("web-01").await?;
    assert_eq!(
        text(&row, "collectorConfigStatus")?.as_deref(),
        Some("applied")
    );
    assert_eq!(
        row.try_get::<Option<bool>, _>("isCollectorHealthy")?,
        Some(true)
    );

    // 3. A team config for every system, for hosts labelled env:production, comes first by
    //    order among those that apply; a Windows config placed before it does not apply.
    let team_yaml = format!(
        "# Team config\n{}",
        default_host_collector_config(Some(HostCollectorOsType::Any), UNKNOWN_HOST_FEATURES)
    );
    let windows_yaml = format!(
        "# Windows only\n{}",
        default_host_collector_config(Some(HostCollectorOsType::Windows), UNKNOWN_HOST_FEATURES)
    );
    host.add_config("Windows hosts", "windows", 0, &windows_yaml)
        .await?;
    let team_id = host.add_config("Production", "any", 1, &team_yaml).await?;
    sqlx::query(
        r#"INSERT INTO "HostCollectorConfigLabel" ("hostCollectorConfigId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(team_id)
    .bind(label_id)
    .execute(&host.pool)
    .await?;
    let team_v1 = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT _id FROM "HostCollectorConfigVersion" WHERE "hostCollectorConfigId" = $1"#,
    )
    .bind(team_id)
    .fetch_one(&host.pool)
    .await?;

    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 3,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "remote_config_status": status(&default_sent, APPLIED, None),
        }))
        .await?;
    assert_eq!(sent_file(&answer, "")?, team_yaml);
    let team_sent = sent_hash(&sha256_hex(&team_yaml));
    assert_eq!(answer["remote_config"]["config_hash"], json!(team_sent));
    let row = host.host("web-01").await?;
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("collectorConfigId")?,
        Some(team_id)
    );

    // 4. Running it: the host's page shows the version it runs.
    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 4,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "remote_config_status": status(&team_sent, APPLIED, None),
        }))
        .await?;
    assert!(answer.get("remote_config").is_none(), "{answer}");
    let row = host.host("web-01").await?;
    assert_eq!(text(&row, "collectorConfigHash")?, Some(team_sent.clone()));
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("collectorConfigVersionId")?,
        Some(team_v1)
    );

    // 5. A change that does not start on the host: its error is kept, and it is not sent
    //    again.
    let broken_yaml = format!("{team_yaml}# version 2\n");
    sqlx::query(
        r#"UPDATE "HostCollectorConfig" SET "configYaml" = $2, "configHash" = $3, "currentVersionNumber" = 2 WHERE _id = $1"#,
    )
    .bind(team_id)
    .bind(&broken_yaml)
    .bind(sha256_hex(&broken_yaml))
    .execute(&host.pool)
    .await?;
    host.add_version(team_id, 2, &broken_yaml).await?;
    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 5,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "remote_config_status": status(&team_sent, APPLIED, None),
        }))
        .await?;
    assert_eq!(sent_file(&answer, "")?, broken_yaml);
    let broken_sent = sent_hash(&sha256_hex(&broken_yaml));
    for sequence in [6, 7] {
        let answer = host
            .send(json!({
                "instance_uid": uid_hex,
                "sequence_num": sequence,
                "capabilities": SUPERVISOR_CAPABILITIES,
                "remote_config_status": status(&broken_sent, FAILED, Some("cannot build pipelines: unknown receiver")),
            }))
            .await?;
        assert!(answer.get("remote_config").is_none(), "{answer}");
    }
    let row = host.host("web-01").await?;
    assert_eq!(
        text(&row, "collectorConfigStatus")?.as_deref(),
        Some("failed")
    );
    assert_eq!(
        text(&row, "collectorFailedConfigHash")?,
        Some(broken_sent.clone())
    );
    assert_eq!(
        text(&row, "collectorConfigError")?.as_deref(),
        Some("cannot build pipelines: unknown receiver")
    );

    // 6. Unhealthy, then stopped: nothing new is sent to a collector that is stopping.
    host.send(json!({
        "instance_uid": uid_hex,
        "sequence_num": 8,
        "capabilities": SUPERVISOR_CAPABILITIES,
        "health": { "healthy": false, "last_error": "exporter failed" },
    }))
    .await?;
    let row = host.host("web-01").await?;
    assert_eq!(
        row.try_get::<Option<bool>, _>("isCollectorHealthy")?,
        Some(false)
    );
    assert_eq!(
        text(&row, "collectorHealthError")?.as_deref(),
        Some("exporter failed")
    );
    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 9,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "agent_disconnect": {},
        }))
        .await?;
    assert!(
        answer.get("remote_config").is_none() && answer.get("connection_settings").is_none(),
        "{answer}"
    );
    let row = host.host("web-01").await?;
    assert_eq!(
        text(&row, "collectorHealthError")?.as_deref(),
        Some("The collector service stopped.")
    );

    // 7. Installed again: a new instance, a new run - what failed before no longer holds, and
    //    the config is sent again.
    let reinstalled = Uuid::new_v4();
    let answer = host
        .send(json!({
            "instance_uid": hex::encode(reinstalled.as_bytes()),
            "sequence_num": 0,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "agent_description": installed,
        }))
        .await?;
    assert_eq!(sent_file(&answer, "")?, broken_yaml);
    let row = host.host("web-01").await?;
    assert_eq!(
        text(&row, "collectorInstanceUid")?,
        Some(reinstalled.hyphenated().to_string())
    );
    assert_eq!(
        text(&row, "collectorConfigStatus")?.as_deref(),
        Some("waiting")
    );
    assert_eq!(text(&row, "collectorFailedConfigHash")?, None);
    assert_eq!(text(&row, "collectorConfigError")?, None);
    let hosts: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Host" WHERE "projectId" = $1"#)
        .bind(host.project_id)
        .fetch_one(&host.pool)
        .await?;
    assert_eq!(hosts, 1, "one host, whatever its instance");
    assert_eq!(feed_of(&host.pool, host_id).await?.len(), 1, "told once");
    Ok(())
}

#[tokio::test]
async fn a_picked_config_wins_until_it_is_deleted_and_unplaceable_messages_are_answered(
) -> TestResult {
    let Some((_db, host)) = Host::new().await? else {
        return Ok(());
    };
    let uid = Uuid::new_v4();
    let uid_hex = hex::encode(uid.as_bytes());

    // A host whose installer reported nothing about it: host metrics only.
    let answer = host
        .send(json!({
            "instance_uid": uid_hex,
            "sequence_num": 0,
            "agent_description": description(&[("host.name", "db-01"), ("os.type", "linux")]),
        }))
        .await?;
    let linux_yaml =
        default_host_collector_config(Some(HostCollectorOsType::Linux), UNKNOWN_HOST_FEATURES);
    assert_eq!(sent_file(&answer, "")?, linux_yaml);
    // A supervisor that does not report heartbeats is not told an interval.
    assert!(answer.get("connection_settings").is_none(), "{answer}");

    // Picked for the host: a config for another system still wins.
    let picked_yaml = format!(
        "# Picked\n{}",
        default_host_collector_config(Some(HostCollectorOsType::Windows), UNKNOWN_HOST_FEATURES)
    );
    let picked = host
        .add_config("Picked", "windows", 5, &picked_yaml)
        .await?;
    sqlx::query(
        r#"UPDATE "Host" SET "isCollectorConfigPinned" = true, "collectorConfigId" = $2 WHERE "projectId" = $1"#,
    )
    .bind(host.project_id)
    .bind(picked)
    .execute(&host.pool)
    .await?;
    let answer = host
        .send(json!({ "instance_uid": uid_hex, "sequence_num": 1 }))
        .await?;
    assert_eq!(sent_file(&answer, "")?, picked_yaml);
    assert!(
        answer.get("flags").is_none(),
        "found by its instance: {answer}"
    );

    // Deleted: the host goes back to what applies to it, and is no longer pinned.
    sqlx::query(r#"UPDATE "HostCollectorConfig" SET "deletedAt" = now() WHERE _id = $1"#)
        .bind(picked)
        .execute(&host.pool)
        .await?;
    let answer = host
        .send(json!({ "instance_uid": uid_hex, "sequence_num": 2 }))
        .await?;
    assert_eq!(sent_file(&answer, "")?, linux_yaml);
    let row = host.host("db-01").await?;
    assert_eq!(
        row.try_get::<Option<bool>, _>("isCollectorConfigPinned")?,
        Some(false)
    );
    assert_eq!(row.try_get::<Option<Uuid>, _>("collectorConfigId")?, None);

    // An instance OneUptime has not seen, with nothing to place it by: send everything.
    let unknown = Uuid::new_v4();
    let answer = host
        .send(json!({ "instance_uid": hex::encode(unknown.as_bytes()), "sequence_num": 4 }))
        .await?;
    assert_eq!(answer["flags"], json!(1), "{answer}");
    assert!(answer.get("remote_config").is_none(), "{answer}");

    // A description without the host's name, and an instance that is not 16 bytes.
    for (message, refusal) in [
        (
            json!({
                "instance_uid": hex::encode(unknown.as_bytes()),
                "agent_description": description(&[("os.type", "linux")]),
            }),
            "The collector did not report host.name, which OneUptime files the host under.",
        ),
        (
            json!({ "instance_uid": "686f73742d7569642d303031", "sequence_num": 7 }),
            "instance_uid must be 16 bytes.",
        ),
    ] {
        let (status, answer) = host
            .post(host.schema.encode("AgentToServer", &message)?)
            .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answer["error_response"]["type"], json!(1), "{answer}");
        assert_eq!(answer["error_response"]["error_message"], json!(refusal));
        assert!(answer.get("remote_config").is_none(), "{answer}");
    }

    // Bytes that are not an AgentToServer: a 400, with an OpAMP error the supervisor reads.
    let (status, answer) = host.post(vec![0x0a, 0x10, 0x01]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error_response"]["error_message"],
        json!("The request is not an OpAMP AgentToServer message.")
    );
    let hosts: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Host" WHERE "projectId" = $1"#)
        .bind(host.project_id)
        .fetch_one(&host.pool)
        .await?;
    assert_eq!(hosts, 1);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// A host that a probe read before.
// ---------------------------------------------------------------------------------------------

impl Host {
    /// Sends the memory of a machine to `/otlp`, as its collector does.
    async fn send_a_metric(&self, resource: &[(&str, &str)]) -> TestResult {
        let store = PgTelemetryServiceStore::new(self.pool.clone());
        let pipeline = Pipeline::over(Arc::new(store)).map_err(|error| error.to_string())?;
        pipeline.keys.insert_policy(
            SECRET,
            TelemetryIngestionKeyPolicy {
                project_id: self.project_id.to_string(),
                ingestion_key_id: Uuid::new_v4().to_string(),
                key_type: TelemetryIngestionKeyType::Server,
                is_enabled: true,
                expires_at: None,
                allowed_origins: Vec::new(),
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
        );
        let resource: Vec<Value> = resource
            .iter()
            .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
            .collect();
        let body = json!({ "resourceMetrics": [{
            "resource": { "attributes": resource },
            "scopeMetrics": [{ "metrics": [{
                "name": "system.memory.utilization", "unit": "1",
                "gauge": { "dataPoints": [
                    { "timeUnixNano": "1700000000000000000", "asDouble": 0.5 }
                ] }
            }] }]
        }] });
        let request = Request::post("/otlp/v1/metrics")
            .header("x-oneuptime-token", SECRET)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?;
        let answer = build_otlp_http_router(pipeline.service)
            .oneshot(request)
            .await?;
        assert_eq!(answer.status(), StatusCode::OK);
        Ok(())
    }
}

/// A host that was added by its full name, or by its address, and is called otherwise on the
/// machine: the collector its page installs reports into that host, which keeps its labels, its
/// owners and its monitors, and no second host is made.
#[tokio::test]
async fn a_host_stays_one_host_when_a_collector_takes_over_from_the_probe() -> TestResult {
    let Some((_db, host)) = Host::new().await? else {
        return Ok(());
    };
    let (pool, project) = (&host.pool, host.project_id.to_string());
    let project = project.as_str();
    let ada = json!({ "name": "Ada Lovelace", "email": "ada@example.com" });
    let ada = seed(pool, project, "User", ada).await?;
    let label = json!({ "name": "Production", "color": "#000000" });
    let label = seed(pool, project, "Label", label).await?;
    let status = json!({ "name": "Operational", "color": "#00ff00", "priority": 1 });
    let status = seed(pool, project, "MonitorStatus", status).await?;
    let mut added = Vec::new();
    for (identifier, machine) in [
        ("web-prod-01.example.com", "web-prod-01"),
        ("10.0.0.7", "DB-PROD-01"),
    ] {
        let id = seed(
            pool,
            project,
            "Host",
            json!({
                "name": format!("Added as {identifier}"), "hostIdentifier": identifier,
                "collectionMethod": "Probe"
            }),
        )
        .await?;
        link(pool, ("Host", &id), "labels", &label).await?;
        let owner = json!({ "hostId": id, "userId": ada, "isOwnerNotified": true });
        seed(pool, project, "HostOwnerUser", owner).await?;
        let monitor = json!({
            "name": identifier, "monitorType": "Host", "currentMonitorStatusId": status
        });
        let monitor = seed(pool, project, "Monitor", monitor).await?;
        link(pool, ("Monitor", &monitor), "hosts", &id).await?;
        added.push((identifier, machine, id));
    }

    for (identifier, machine, _) in &added {
        host.send(json!({
            "instance_uid": hex::encode(Uuid::new_v4().as_bytes()),
            "sequence_num": 0,
            "capabilities": SUPERVISOR_CAPABILITIES,
            "agent_description": description(&[
                ("host.name", machine),
                ("os.type", "linux"),
                ("oneuptime.host.identifier", identifier),
            ]),
        }))
        .await?;
        host.send_a_metric(&[
            ("host.name", machine),
            ("os.type", "linux"),
            ("oneuptime.host.identifier", identifier),
        ])
        .await?;
    }

    let hosts: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "Host" WHERE "projectId" = $1"#)
        .bind(host.project_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(hosts, 2);
    for (identifier, _, id) in &added {
        let row = host.host(identifier).await?;
        assert_eq!(row.try_get::<Uuid, _>("_id")?.to_string(), *id);
        assert_eq!(
            text(&row, "name")?,
            Some(format!("Added as {identifier}")),
            "it keeps the name it was given"
        );
        assert!(text(&row, "collectorInstanceUid")?.is_some());
        assert_eq!(
            text(&row, "otelCollectorStatus")?.as_deref(),
            Some("connected")
        );
        assert_eq!(
            ruled(pool, "Host", id).await?,
            (vec![label.clone()], vec![(ada.clone(), true)])
        );
        let monitors: Vec<String> = sqlx::query_scalar(
            r#"SELECT m."name" FROM "Monitor" m JOIN "MonitorHost" mh ON mh."monitorId" = m."_id"
                WHERE mh."hostId" = $1::uuid"#,
        )
        .bind(id)
        .fetch_all(pool)
        .await?;
        assert_eq!(monitors, [identifier.to_string()]);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The rules of a host the collector adds.
// ---------------------------------------------------------------------------------------------

/// A host the collector adds takes its project's label rules, then its owner rules - one that
/// matches a label a label rule gave it among them - as Node's `HostService` applied them to the
/// host it created, and its feed says which rules did it after saying how it came.
#[tokio::test]
async fn a_host_the_collector_adds_takes_its_projects_rules() -> TestResult {
    let Some((_db, host)) = Host::new().await? else {
        return Ok(());
    };
    let (pool, project) = (&host.pool, host.project_id.to_string());
    let project = project.as_str();
    let ada = seed(
        pool,
        project,
        "User",
        json!({ "name": "Ada Lovelace", "email": "ada@example.com" }),
    )
    .await?;
    let team = seed(pool, project, "Team", json!({ "name": "SRE" })).await?;
    let member = json!({ "teamId": team, "userId": ada, "hasAcceptedInvitation": true });
    seed(pool, project, "TeamMember", member).await?;
    let web = json!({ "name": "Web", "color": "#000000" });
    let label = seed(pool, project, "Label", web).await?;
    let rules = json!({ "name": "Web hosts", "hostNamePattern": "^web" });
    let rule = seed(pool, project, "HostLabelRule", rules).await?;
    link(pool, ("HostLabelRule", &rule), "labelsToAdd", &label).await?;
    let owners = json!({ "name": "Web owners" });
    let rule = seed(pool, project, "HostOwnerRule", owners).await?;
    link(pool, ("HostOwnerRule", &rule), "hostLabels", &label).await?;
    link(pool, ("HostOwnerRule", &rule), "ownerUsers", &ada).await?;

    host.send(json!({
        "instance_uid": hex::encode(Uuid::new_v4().as_bytes()),
        "sequence_num": 0,
        "capabilities": SUPERVISOR_CAPABILITIES,
        "agent_description": description(&[("host.name", "web-02"), ("os.type", "linux")]),
    }))
    .await?;

    let host_id: Uuid = host.host("web-02").await?.try_get("_id")?;
    assert_eq!(
        ruled(pool, "Host", &host_id.to_string()).await?,
        (vec![label], vec![(ada, false)])
    );
    let told: Vec<String> = feed_of(pool, host_id)
        .await?
        .into_iter()
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(
        told,
        vec![
            "HostCreated",
            "LabelRuleExecuted",
            "OwnerUserAdded",
            "OwnerRuleExecuted"
        ]
    );
    Ok(())
}
