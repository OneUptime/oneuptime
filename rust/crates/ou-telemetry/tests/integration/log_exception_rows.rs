//! What an exception found in a log keeps, as Node's `OtelLogsIngestService` wrote it (#15471):
//! where it was found (`exception.source: log`, so Logs bills it, #6590), the record's severity,
//! for a mobile app's crash, ANR or hang the event it was reported as and a hang's duration, for
//! an iOS crash the reporter that sent it, and the install it happened on - and none of the
//! record's own attributes. A span's exception says `span`, whatever the span put under the key.
//!
//! And what an exception found in a span keeps, as Node's `OtelTracesIngestService` wrote it
//! (#15489): its event's own attributes, less the ones promoted to columns, the install its span's
//! resource names, and the user its event, its span or their resource names - and none at all for
//! an exception its emitter declared no defect (`error.class`).
//!
//! The records go through the OTLP ingest on a real PostgreSQL; what is stored is read back from
//! the write-ahead log ClickHouse is fed from, or from a real ClickHouse it is drained into.

use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, WalConfig};
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::{
    decode_logs_json, decode_traces_json, TABLE_EXCEPTION_V3, TABLE_LOG_V3, TABLE_SPAN_V3,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const INSTALLATION_ID: &str = "1b4e28ba-2fa1-11d2-883f-0016d3cca427";
const DEVICE_ID: &str = "8C1A0C4E-0E5B-4F3D-9F0A-2B6C7D8E9F10";
const STACK: &str = "Error: Something broke\n    at handler (app.js:10:5)";

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: tempfile::TempDir,
    pool: PgPool,
    service: OtlpIngestService,
    auth: AuthorizedIngest,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Shop', $1, 1)"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;
    let wal = tempfile::tempdir()?;
    let service = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(wal.path()),
        ))?),
        encryption_secret: "log-exception-rows-secret".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            Arc::new(LocalCacheBackend::new(4096)),
        )),
    };
    let auth = AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id,
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    };
    Ok(Some(Harness {
        _db: db,
        _wal: wal,
        pool,
        service,
        auth,
    }))
}

fn string(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn now_nano() -> String {
    chrono::Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .to_string()
}

/// One log record of `resource`, in OTLP/JSON.
fn logs(resource: Vec<Value>, record: Value) -> Value {
    json!({
        "resourceLogs": [{
            "resource": {"attributes": resource},
            "scopeLogs": [{"scope": {"name": "io.opentelemetry.crash"}, "logRecords": [record]}],
        }],
    })
}

impl Harness {
    async fn ingest_logs(&self, body: &Value) -> TestResult {
        let request = decode_logs_json(body.to_string().as_bytes())?;
        self.service
            .ingest_typed_logs(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    async fn ingest_traces(&self, body: &Value) -> TestResult {
        let request = decode_traces_json(body.to_string().as_bytes())?;
        self.service
            .ingest_typed_traces(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    /// The rows of `table` written for ClickHouse, in order.
    async fn rows(&self, table: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        self.service.wal_writer.flush_all_to_wal().await?;
        let mut rows = Vec::new();
        for (_, record) in self.service.wal_writer.wal().read_all_sync()? {
            if record.table != table {
                continue;
            }
            for line in record.payload.split(|b| *b == b'\n') {
                if !line.is_empty() {
                    rows.push(serde_json::from_slice(line)?);
                }
            }
        }
        Ok(rows)
    }

    async fn only_exception(&self) -> Result<Value, Box<dyn std::error::Error>> {
        let mut rows = self.rows(TABLE_EXCEPTION_V3).await?;
        assert_eq!(rows.len(), 1, "{rows:#?}");
        Ok(rows.remove(0))
    }

    /// `columns` of the project's rows of `table` as a real ClickHouse holds them, in `order`: the
    /// write-ahead log drained into `ch` as the server drains it.
    async fn stored(
        &self,
        ch: &ClickHouseClient,
        columns: &str,
        table: &str,
        order: &str,
    ) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        self.service.wal_writer.flush_and_drain(ch).await?;
        Ok(ch
            .query_json_rows(&format!(
                "SELECT {columns} FROM {}.{table} WHERE projectId = '{}' ORDER BY {order}",
                ch.database(),
                self.auth.policy.project_id
            ))
            .await?)
    }

    /// The messages of the project's exceptions as PostgreSQL's Issues list holds them.
    async fn issues(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        Ok(sqlx::query_scalar(
            r#"SELECT COALESCE("message", '') FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "message""#,
        )
        .bind(&self.auth.policy.project_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// A span of `resource` with its `attributes` and its `events`, in OTLP/JSON.
fn span(span_id: &str, attributes: Vec<Value>, events: Vec<Value>) -> Value {
    let now = now_nano();
    json!({
        "traceId": "0af7651916cd43dd8448eb211c80319c",
        "spanId": span_id,
        "name": format!("GET /checkout/{span_id}"),
        "kind": 2,
        "startTimeUnixNano": now,
        "endTimeUnixNano": now,
        "status": {"code": 2},
        "attributes": attributes,
        "events": events,
    })
}

/// An `exception` event, `message` its message, with `attributes` besides: thrown from a file of
/// its own, so that each is an exception of its own.
fn exception_event(message: &str, attributes: Vec<Value>) -> Value {
    let file: String = message
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut all = vec![
        string("exception.type", "Error"),
        string("exception.message", message),
        string(
            "exception.stacktrace",
            &format!("Error: {message}\n    at handler (src/{file}.js:10:5)"),
        ),
    ];
    all.extend(attributes);
    json!({"name": "exception", "timeUnixNano": now_nano(), "attributes": all})
}

/// Spans of one resource each, in OTLP/JSON.
fn traces(resources: Vec<(Vec<Value>, Vec<Value>)>) -> Value {
    let resource_spans: Vec<Value> = resources
        .into_iter()
        .map(|(resource, spans)| {
            json!({
                "resource": {"attributes": resource},
                "scopeSpans": [{"scope": {}, "spans": spans}],
            })
        })
        .collect();
    json!({"resourceSpans": resource_spans})
}

/// #15489: an exception found in a span keeps its event's own attributes, as the rules left them
/// and less the keys promoted to columns, so `exception.code` stays; the install its span's
/// resource names; and where it was found. None of the span's own: the span keeps them. Its user
/// is the one its event names, else its span, else their resource, as Node's
/// `readExceptionUserId([event, span])` read it.
#[tokio::test]
async fn a_span_s_exception_keeps_its_event_s_attributes_and_user_as_node_wrote_them() -> TestResult
{
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "ExceptionItemV3"]).await?
    );
    let app = || {
        vec![
            string("service.name", "pos-terminal"),
            string("app.installation.id", INSTALLATION_ID),
            string("device.id", DEVICE_ID),
        ]
    };
    let long_user = "u".repeat(300);
    harness
        .ingest_traces(&traces(vec![
            (
                app(),
                vec![
                    // The event names its user and an HTTP status; the span another user.
                    span(
                        "1000000000000001",
                        vec![
                            string("http.route", "/checkout"),
                            string("user.id", "span-user"),
                        ],
                        vec![exception_event(
                            "a: the event's own",
                            vec![
                                json!({"key": "exception.escaped", "value": {"boolValue": true}}),
                                json!({"key": "exception.code", "value": {"intValue": "503"}}),
                                json!({"key": "exception.retryable", "value": {"boolValue": false}}),
                                json!({"key": "db", "value": {"kvlistValue": {"values": [
                                    string("system", "postgresql"),
                                ]}}}),
                                string("enduser.id", "  event-user  "),
                                string("exception.source", "log"),
                            ],
                        )],
                    ),
                    // The event names none: its span's.
                    span(
                        "1000000000000002",
                        vec![string("enduser.id", "span-user-2")],
                        vec![exception_event("b: the span's user", vec![])],
                    ),
                    // A user id is cut to 256 characters, and a number is its digits.
                    span(
                        "1000000000000003",
                        vec![],
                        vec![
                            exception_event(
                                "c: a long user id",
                                vec![string("user.id", &long_user)],
                            ),
                            exception_event(
                                "d: a numeric user id",
                                vec![json!({"key": "enduser.pseudo.id", "value": {"intValue": "42"}})],
                            ),
                        ],
                    ),
                ],
            ),
            (
                // Neither names one: the resource's.
                vec![
                    string("service.name", "checkout"),
                    string("enduser.pseudo.id", "resource-pseudo"),
                ],
                vec![span(
                    "1000000000000004",
                    vec![],
                    vec![exception_event("e: the resource's user", vec![])],
                )],
            ),
        ]))
        .await?;

    let rows = harness
        .stored(
            &ch,
            "message, attributes, attributeKeys, userId, escaped",
            TABLE_EXCEPTION_V3,
            "message",
        )
        .await?;
    assert_eq!(rows.len(), 5, "{rows:#?}");
    let of = |message: &str| {
        rows.iter()
            .find(|row| row["message"] == json!(message))
            .cloned()
            .unwrap_or_default()
    };

    let own = of("a: the event's own");
    assert_eq!(
        own["attributes"],
        json!({
            "db.system": "postgresql",
            "enduser.id": "  event-user  ",
            "exception.code": "503",
            "exception.retryable": "false",
            "exception.source": "span",
            "resource.app.installation.id": INSTALLATION_ID,
            "resource.device.id": DEVICE_ID,
        })
    );
    assert_eq!(
        own["attributeKeys"],
        json!([
            "db.system",
            "enduser.id",
            "exception.code",
            "exception.retryable",
            "exception.source",
            "resource.app.installation.id",
            "resource.device.id",
        ])
    );
    // The event's user before its span's, trimmed.
    assert_eq!(own["userId"], json!("event-user"));
    assert_eq!(own["escaped"], json!(true));

    let span_users = of("b: the span's user");
    assert_eq!(span_users["userId"], json!("span-user-2"));
    assert_eq!(
        span_users["attributes"],
        json!({
            "exception.source": "span",
            "resource.app.installation.id": INSTALLATION_ID,
            "resource.device.id": DEVICE_ID,
        })
    );
    assert_eq!(of("c: a long user id")["userId"], json!("u".repeat(256)));
    assert_eq!(of("d: a numeric user id")["userId"], json!("42"));
    let resource_user = of("e: the resource's user");
    assert_eq!(resource_user["userId"], json!("resource-pseudo"));
    assert_eq!(
        resource_user["attributes"],
        json!({"exception.source": "span"})
    );

    // The span keeps its own attributes.
    let spans = harness
        .stored(&ch, "spanId, attributes", TABLE_SPAN_V3, "spanId")
        .await?;
    assert_eq!(spans[0]["attributes"]["http.route"], json!("/checkout"));
    assert_eq!(spans[0]["attributes"]["user.id"], json!("span-user"));
    Ok(())
}

/// #18106: `exception.escaped` is a boolean, or the text of one: Python's SDK writes `True` when
/// nothing caught the exception and `False` when something did.
#[tokio::test]
async fn an_exception_says_whether_it_was_caught_as_its_sdk_writes_it() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "ExceptionItemV3"]).await?
    );
    let text = |text: &str| Some(json!({"stringValue": text}));
    let said = [
        (Some(json!({"boolValue": true})), json!(true)),
        (Some(json!({"boolValue": false})), json!(false)),
        (text("True"), json!(true)),
        (text("False"), json!(false)),
        (text("true"), json!(true)),
        (text("false"), json!(false)),
        (text(" TRUE "), json!(true)),
        (text("yes"), Value::Null),
        (text("1"), Value::Null),
        (text(""), Value::Null),
        (Some(json!({"intValue": "1"})), Value::Null),
        (None, Value::Null),
    ];
    let events = said
        .iter()
        .enumerate()
        .map(|(number, (escaped, _))| {
            let escaped = escaped.iter();
            let escaped = escaped.map(|value| json!({"key": "exception.escaped", "value": value}));
            exception_event(&format!("case {number:02}"), escaped.collect())
        })
        .collect();
    harness
        .ingest_traces(&traces(vec![(
            vec![string("service.name", "checkout")],
            vec![span("3000000000000001", vec![], events)],
        )]))
        .await?;

    let rows = harness
        .stored(&ch, "message, escaped", TABLE_EXCEPTION_V3, "message")
        .await?;
    assert_eq!(rows.len(), said.len(), "{rows:#?}");
    for (row, (sent, escaped)) in rows.iter().zip(&said) {
        assert_eq!(&row["escaped"], escaped, "{sent:?}");
    }
    Ok(())
}

/// #15489: an emitter can declare an exception no defect - invalid input it rejected
/// (`error.class: user-error`), a credential it correctly refused (`expected-denial`) - and it
/// files no Issue: no exception row, no exception in the Issues list, and the span says it has
/// none. Any other class, or one this does not know, stays an Issue.
#[tokio::test]
async fn an_exception_its_emitter_declared_no_defect_files_no_issue() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "ExceptionItemV3"]).await?
    );
    let class = |value: &str| vec![string("error.class", value)];
    harness
        .ingest_traces(&traces(vec![(
            vec![string("service.name", "checkout")],
            vec![
                span(
                    "2000000000000001",
                    vec![],
                    vec![
                        exception_event("Card number is invalid", class("user-error")),
                        exception_event("Password is wrong", class("expected-denial")),
                        exception_event("Upstream timed out", class("infrastructure")),
                        exception_event("Nobody knows", class("unknown")),
                        exception_event("A class of its own", class("User-Error")),
                        exception_event(
                            "A class that is no text",
                            vec![json!({"key": "error.class", "value": {"intValue": "1"}})],
                        ),
                    ],
                ),
                span(
                    "2000000000000002",
                    vec![],
                    vec![exception_event("Coupon has expired", class("user-error"))],
                ),
            ],
        )]))
        .await?;

    let rows = harness
        .stored(&ch, "message, attributes", TABLE_EXCEPTION_V3, "message")
        .await?;
    let messages: Vec<&Value> = rows.iter().map(|row| &row["message"]).collect();
    assert_eq!(
        messages,
        [
            "A class of its own",
            "A class that is no text",
            "Nobody knows",
            "Upstream timed out"
        ],
        "{rows:#?}"
    );
    // What the emitter declared is kept, as every other key of its event.
    assert_eq!(
        rows[3]["attributes"]["error.class"],
        json!("infrastructure")
    );
    assert_eq!(
        harness.issues().await?,
        [
            "A class of its own",
            "A class that is no text",
            "Nobody knows",
            "Upstream timed out"
        ]
    );

    // The span's events are stored as they came; the one whose only exception is no defect has
    // none.
    let spans = harness
        .stored(&ch, "spanId, hasException, events", TABLE_SPAN_V3, "spanId")
        .await?;
    assert_eq!(spans.len(), 2, "{spans:#?}");
    assert_eq!(spans[0]["hasException"], json!(true));
    assert_eq!(spans[1]["hasException"], json!(false));
    let events: Value = serde_json::from_str(spans[1]["events"].as_str().unwrap_or("[]"))?;
    assert_eq!(events[0]["name"], json!("exception"));
    Ok(())
}

#[tokio::test]
async fn an_exception_found_in_a_log_keeps_node_s_attributes_and_none_of_the_record_s() -> TestResult
{
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    harness
        .ingest_logs(&logs(
            vec![
                string("service.name", "checkout"),
                string("service.version", "1.4.2"),
                string("user.id", "the-process-user"),
            ],
            json!({
                "timeUnixNano": now_nano(),
                "severityNumber": 17,
                "severityText": "ERROR",
                "body": {"stringValue": "Something broke"},
                "attributes": [
                    string("exception.type", "Error"),
                    string("exception.message", "Something broke"),
                    string("exception.stacktrace", STACK),
                    string("http.route", "/checkout"),
                    string("enduser.id", "  u-42  "),
                ],
            }),
        ))
        .await?;

    let row = harness.only_exception().await?;
    // Found in a log, billed with Logs; the record's severity; nothing of the record's own.
    assert_eq!(
        row["attributes"],
        json!({"exception.source": "log", "log.severityText": "Error"})
    );
    assert_eq!(
        row["attributeKeys"],
        json!(["exception.source", "log.severityText"])
    );
    // The user the record names, its own before its resource's, trimmed.
    assert_eq!(row["userId"], json!("u-42"));
    assert_eq!(row["release"], json!("1.4.2"));
    assert_eq!(row["message"], json!("Something broke"));
    assert_eq!(row["stackTrace"], json!(STACK));
    // The record keeps its own attributes.
    let records = harness.rows(TABLE_LOG_V3).await?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["attributes"]["http.route"], json!("/checkout"));
    Ok(())
}

#[tokio::test]
async fn a_record_that_names_its_user_only_on_its_resource_is_its_resource_s() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    harness
        .ingest_logs(&logs(
            vec![
                string("service.name", "checkout"),
                string("enduser.pseudo.id", "pseudo-7"),
            ],
            json!({
                "timeUnixNano": now_nano(),
                "severityNumber": 21,
                "attributes": [
                    string("exception.type", "Error"),
                    string("exception.message", "Fatal"),
                    string("user.id", "   "),
                ],
            }),
        ))
        .await?;
    let row = harness.only_exception().await?;
    assert_eq!(row["userId"], json!("pseudo-7"));
    assert_eq!(row["attributes"]["log.severityText"], json!("Fatal"));
    Ok(())
}

#[tokio::test]
async fn a_mobile_crash_or_anr_keeps_the_event_it_was_reported_as_and_its_install() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let resource = || {
        vec![
            string("service.name", "pos-terminal"),
            string("os.name", "Android"),
            string("app.installation.id", INSTALLATION_ID),
        ]
    };
    harness
        .ingest_logs(&logs(
            resource(),
            json!({
                "timeUnixNano": now_nano(),
                "eventName": "app.crash",
                "attributes": [
                    string("exception.type", "java.lang.IllegalStateException"),
                    string("exception.message", "Printer not connected"),
                    string("exception.stacktrace", "java.lang.IllegalStateException: Printer not connected\n\tat com.pos.Printer.print(Printer.java:42)"),
                    string("thread.name", "main"),
                ],
            }),
        ))
        .await?;
    harness
        .ingest_logs(&logs(
            resource(),
            json!({
                "timeUnixNano": now_nano(),
                "eventName": "device.anr",
                "attributes": [string("exception.stacktrace", "\tat android.os.MessageQueue.nativePollOnce(Native Method)")],
            }),
        ))
        .await?;

    let rows = harness.rows(TABLE_EXCEPTION_V3).await?;
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(
        rows[0]["attributes"],
        json!({
            "exception.source": "log",
            "log.severityText": "Unspecified",
            "event.name": "app.crash",
            "resource.app.installation.id": INSTALLATION_ID,
        })
    );
    assert_eq!(rows[0]["escaped"], json!(true));
    assert_eq!(
        rows[1]["attributes"],
        json!({
            "exception.source": "log",
            "log.severityText": "Unspecified",
            "event.name": "device.anr",
            "resource.app.installation.id": INSTALLATION_ID,
        })
    );
    assert_eq!(rows[1]["exceptionType"], json!("ANR"));
    Ok(())
}

/// An iOS app's MetricKit diagnostic, as opentelemetry-swift 2.3.0 sends it: named in its
/// `name` attribute alone, the install its resource's `device.id`.
fn metrickit(attributes: Vec<Value>) -> Value {
    logs(
        vec![
            string("service.name", "Storefront"),
            string("service.version", "4.2 (812)"),
            string("device.id", DEVICE_ID),
            string("os.name", "iOS"),
        ],
        json!({
            "timeUnixNano": now_nano(),
            "observedTimeUnixNano": now_nano(),
            "attributes": attributes,
        }),
    )
}

#[tokio::test]
async fn an_ios_hang_keeps_how_long_it_lasted() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let tree = json!({
        "callStacks": [{
            "threadAttributed": true,
            "callStackRootFrames": [{
                "binaryUUID": "70B89F27-1634-3580-A695-57CDB41D7743",
                "offsetIntoBinaryTextSegment": 42000,
                "sampleCount": 20,
                "binaryName": "Storefront",
                "address": 4_295_009_000_u64,
            }],
        }],
        "callStackPerThread": true,
    });
    harness
        .ingest_logs(&metrickit(vec![
            string("name", "metrickit.diagnostic.hang"),
            json!({"key": "metrickit.diagnostic.hang.hang_duration", "value": {"doubleValue": 3.2}}),
            string("exception.stacktrace", &tree.to_string()),
        ]))
        .await?;

    let row = harness.only_exception().await?;
    assert_eq!(row["exceptionType"], json!("Hang"));
    assert_eq!(
        row["attributes"],
        json!({
            "exception.source": "log",
            "log.severityText": "Unspecified",
            "event.name": "metrickit.diagnostic.hang",
            "metrickit.diagnostic.hang.hang_duration": "3.2",
            "resource.device.id": DEVICE_ID,
        })
    );
    Ok(())
}

#[tokio::test]
async fn an_ios_crash_says_which_reporter_sent_it() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let report = [
        "Incident Identifier: 9A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D",
        "Process:         Storefront [4521]",
        "Code Type:       ARM-64",
        "",
        "Exception Type:  EXC_BAD_ACCESS (SIGSEGV)",
        "Triggered by Thread:  0",
        "",
        "Thread 0 Crashed:",
        "0   Storefront                    \t0x0000000100042000 0x100004000 + 253952",
        "1   UIKitCore                     \t0x00000001a3b4c5d8 0x1a3a00000 + 1361368",
        "",
        "Binary Images:",
        "0x100004000 - 0x100167fff Storefront arm64  <70b89f2716343580a69557cdb41d7743> /private/var/containers/Bundle/Application/1C2D3E4F/Storefront.app/Storefront",
        "",
    ]
    .join("\n");
    harness
        .ingest_logs(&metrickit(vec![
            string("event.name", "device.crash"),
            string("exception.type", "EXC_BAD_ACCESS (SIGSEGV)"),
            string("exception.message", "Could not access memory"),
            string("exception.stacktrace", &report),
        ]))
        .await?;
    let tree = json!({
        "callStackPerThread": true,
        "callStacks": [{
            "threadAttributed": true,
            "callStackFrames": [
                {"binaryUUID": "70B89F27-1634-3580-A695-57CDB41D7743", "offsetAddress": 165_304, "binaryName": "Storefront"},
                {"binaryUUID": "77A62F2E-8212-30F3-84C1-E8497440ACF8", "offsetAddress": 6948, "binaryName": "libdyld.dylib"},
            ],
        }],
    });
    harness
        .ingest_logs(&metrickit(vec![
            string("name", "metrickit.diagnostic.crash"),
            string(
                "metrickit.diagnostic.crash.exception.signal.name",
                "SIGSEGV",
            ),
            string(
                "metrickit.diagnostic.crash.exception.mach_exception.name",
                "EXC_BAD_ACCESS",
            ),
            string("exception.type", "EXC_BAD_ACCESS"),
            string("exception.message", "Could not access memory"),
            string("exception.stacktrace", &tree.to_string()),
        ]))
        .await?;

    let rows = harness.rows(TABLE_EXCEPTION_V3).await?;
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(
        rows[0]["attributes"],
        json!({
            "exception.source": "log",
            "log.severityText": "Unspecified",
            "event.name": "device.crash",
            "oneuptime.crash.reporter": "kscrash",
            "resource.device.id": DEVICE_ID,
        })
    );
    assert_eq!(
        rows[1]["attributes"],
        json!({
            "exception.source": "log",
            "log.severityText": "Unspecified",
            "event.name": "metrickit.diagnostic.crash",
            "oneuptime.crash.reporter": "metrickit",
            "resource.device.id": DEVICE_ID,
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_name_attribute_outside_metrickit_s_diagnostics_names_no_fault() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    // A `name` attribute can mean anything outside MetricKit's `metrickit.diagnostic.`
    // namespace: it is no event name, and the record no crash.
    harness
        .ingest_logs(&logs(
            vec![string("service.name", "checkout")],
            json!({
                "timeUnixNano": now_nano(),
                "severityNumber": 17,
                "attributes": [
                    string("name", "device.crash"),
                    string("exception.type", "Error"),
                    string("exception.message", "Something broke"),
                ],
            }),
        ))
        .await?;
    let row = harness.only_exception().await?;
    assert_eq!(row["escaped"], Value::Null);
    assert_eq!(
        row["attributes"],
        json!({"exception.source": "log", "log.severityText": "Error"})
    );
    let records = harness.rows(TABLE_LOG_V3).await?;
    assert_eq!(records[0]["attributes"].get("event.name"), None);
    Ok(())
}

#[tokio::test]
async fn a_span_s_exception_says_span_even_when_its_span_says_log() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let now = now_nano();
    harness
        .ingest_traces(&json!({
            "resourceSpans": [{
                "resource": {"attributes": [string("service.name", "checkout")]},
                "scopeSpans": [{"scope": {}, "spans": [{
                    "traceId": "0af7651916cd43dd8448eb211c80319c",
                    "spanId": "b7ad6b7169203331",
                    "name": "GET /checkout",
                    "kind": 2,
                    "startTimeUnixNano": now,
                    "endTimeUnixNano": now,
                    "status": {"code": 2},
                    "attributes": [string("exception.source", "log")],
                    "events": [{
                        "name": "exception",
                        "timeUnixNano": now,
                        "attributes": [
                            string("exception.type", "Error"),
                            string("exception.message", "Something broke"),
                            string("exception.stacktrace", STACK),
                        ],
                    }],
                }]}],
            }],
        }))
        .await?;
    let row = harness.only_exception().await?;
    assert_eq!(row["attributes"]["exception.source"], json!("span"));
    assert!(row["attributeKeys"]
        .as_array()
        .is_some_and(|keys| keys.contains(&json!("exception.source"))));
    Ok(())
}

/// #15594: an exception's release and environment are its resource's, as Node read them for an
/// exception found in a span and one found in a log (`readDeploymentEnvironment`): the
/// environment trimmed, a blank new key falling through to the old one, and a version or an
/// environment the span or the record sets on itself neither. The Issues list reads the same.
#[tokio::test]
async fn an_exception_s_release_and_environment_are_its_resource_s() -> TestResult {
    let Some(harness) = harness().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "ExceptionItemV3", "LogItemV3"])
            .await?
    );
    let shop = || {
        vec![
            string("service.name", "checkout"),
            string("service.version", "2.0.1"),
            string("deployment.environment.name", "  "),
            string("deployment.environment", " staging "),
        ]
    };
    let own = || {
        vec![
            string("service.version", "9.9.9"),
            string("deployment.environment.name", "its-own"),
        ]
    };
    harness
        .ingest_traces(&traces(vec![
            (
                shop(),
                vec![span(
                    "3000000000000001",
                    own(),
                    vec![exception_event("Upstream timed out", vec![])],
                )],
            ),
            (
                vec![string("service.name", "billing")],
                vec![span(
                    "3000000000000002",
                    own(),
                    vec![exception_event("Card declined", vec![])],
                )],
            ),
        ]))
        .await?;
    let mut record = vec![
        string("exception.type", "Error"),
        string("exception.message", "Something broke"),
        string("exception.stacktrace", STACK),
    ];
    record.extend(own());
    harness
        .ingest_logs(&logs(
            shop(),
            json!({"timeUnixNano": now_nano(), "severityNumber": 17, "attributes": record}),
        ))
        .await?;

    let rows = harness
        .stored(
            &ch,
            "message, release, environment",
            TABLE_EXCEPTION_V3,
            "message",
        )
        .await?;
    assert_eq!(
        rows,
        [
            json!({"message": "Card declined", "release": null, "environment": null}),
            json!({"message": "Something broke", "release": "2.0.1", "environment": "staging"}),
            json!({"message": "Upstream timed out", "release": "2.0.1", "environment": "staging"}),
        ]
    );
    let issues: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT COALESCE("message", ''), "firstSeenInRelease", "environment"
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "message""#,
    )
    .bind(&harness.auth.policy.project_id)
    .fetch_all(&harness.pool)
    .await?;
    let staging = || Some("staging".to_string());
    let release = || Some("2.0.1".to_string());
    assert_eq!(
        issues,
        [
            ("Card declined".to_string(), None, None),
            ("Something broke".to_string(), release(), staging()),
            ("Upstream timed out".to_string(), release(), staging()),
        ]
    );
    Ok(())
}

fn attributes(entries: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    entries
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

#[test]
fn a_fault_is_the_first_of_its_event_name_and_metrickit_s_name_that_names_one() {
    use ou_telemetry::stack_trace_parser::{detect_mobile_app_fault, mobile_app_fault_event_name};
    // An event name that names no fault leaves MetricKit's own name to say it (Node's
    // `getMobileAppFaultEventName` reads both).
    let both = attributes(&[
        ("event.name", "app.lifecycle"),
        ("name", " metrickit.diagnostic.crash "),
    ]);
    assert_eq!(
        mobile_app_fault_event_name(&both),
        Some("metrickit.diagnostic.crash")
    );
    assert!(detect_mobile_app_fault(&both).is_some_and(|fault| fault.is_metrickit));
    // The event name wins when it names one.
    let ksc = attributes(&[
        ("event.name", " device.crash "),
        ("name", "metrickit.diagnostic.hang"),
    ]);
    assert_eq!(mobile_app_fault_event_name(&ksc), Some("device.crash"));
    // A `name` outside MetricKit's diagnostics, or its bare prefix, names nothing.
    for name in [
        "device.crash",
        "metrickit.diagnostic.",
        "MetricKit.Diagnostic.Crash",
    ] {
        assert_eq!(
            mobile_app_fault_event_name(&attributes(&[("name", name)])),
            None,
            "{name}"
        );
    }
}

#[test]
fn only_a_metrickit_diagnostic_s_name_is_stamped_as_the_record_s_event() {
    use ou_telemetry::special_logs::stamp_metrickit_diagnostic_event_name;
    let mut diagnostic = attributes(&[("name", " metrickit.diagnostic.cpu_exception ")]);
    assert!(stamp_metrickit_diagnostic_event_name(&mut diagnostic));
    assert_eq!(
        diagnostic.get("event.name").map(String::as_str),
        Some("metrickit.diagnostic.cpu_exception")
    );
    // Its own event name is kept; other names are no event's.
    let mut named = attributes(&[
        ("event.name", "app.crash"),
        ("name", "metrickit.diagnostic.hang"),
    ]);
    assert!(!stamp_metrickit_diagnostic_event_name(&mut named));
    assert_eq!(
        named.get("event.name").map(String::as_str),
        Some("app.crash")
    );
    for name in [
        "mx.diagnostic.crash",
        "device.crash",
        "device.app.hang",
        "metrickit.crash",
    ] {
        let mut other = attributes(&[("name", name)]);
        assert!(!stamp_metrickit_diagnostic_event_name(&mut other), "{name}");
        assert_eq!(other.get("event.name"), None);
    }
}

#[test]
fn a_user_id_is_trimmed_and_cut_and_a_blank_one_names_nobody() {
    use ou_telemetry::exception::{read_exception_user_id, MAX_EXCEPTION_USER_ID_LENGTH};
    let long = format!("  {}  ", "u".repeat(600));
    let bag = attributes(&[("user.id", &long)]);
    assert_eq!(
        read_exception_user_id(&[&bag]),
        "u".repeat(MAX_EXCEPTION_USER_ID_LENGTH)
    );
    // The first bag's own keys, then the next bag's, then the resources'.
    let event = attributes(&[
        ("enduser.pseudo.id", "pseudo"),
        ("resource.user.id", "process"),
    ]);
    let span = attributes(&[("user.id", "request-user")]);
    assert_eq!(read_exception_user_id(&[&event, &span]), "pseudo");
    let blank = attributes(&[("user.id", " "), ("resource.user.id", "process")]);
    assert_eq!(read_exception_user_id(&[&blank]), "process");
    assert_eq!(read_exception_user_id(&[&attributes(&[])]), "");
}

#[tokio::test]
async fn docker_compose_stderr_corpus_and_inferred_severity_gate_exception_extraction() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let ts = now_nano();

    // 1. Benign Docker Compose stderr records (as emitted by the collector / unified agent):
    //    Postgres LOG/DETAIL/HINT/STATEMENT, Redis */#/banner, Nginx [notice]/access,
    //    Alembic, Prisma, curl, Spring Boot, Uvicorn, OTel collector startup.
    let benign_records = vec![
        json!({
            "timeUnixNano": ts,
            "severityNumber": 9,
            "severityText": "LOG",
            "body": {"stringValue": "2026-11-26 03:59:26.495 UTC [73] LOG:  database system is ready to accept connections"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 0,
            "severityText": "",
            "body": {"stringValue": "2026-11-26 03:59:26.552 UTC [77] DETAIL:  Key (email)=(alice@example.com) already exists."},
            "attributes": [
                string("log.iostream", "stderr"),
                {"key": "oneuptime.severity.inferred", "value": {"boolValue": true}},
            ],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 0,
            "severityText": "",
            "body": {"stringValue": "2026-11-26 03:59:26.552 UTC [77] HINT:  Future log output will appear in directory \"log\"."},
            "attributes": [
                string("log.iostream", "stderr"),
                {"key": "oneuptime.severity.inferred", "value": {"boolValue": true}},
            ],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 10,
            "severityText": "*",
            "body": {"stringValue": "1:M 26 Nov 2026 04:02:18.123 * Ready to accept connections tcp"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 13,
            "severityText": "#",
            "body": {"stringValue": "1:C 26 Nov 2026 04:02:18.120 # oO0OoO0OoO0Oo Redis is starting oO0OoO0OoO0Oo"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 10,
            "severityText": "notice",
            "body": {"stringValue": "2026/11/26 04:02:14 [notice] 1#1: start worker processes"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 0,
            "severityText": "",
            "body": {"stringValue": "172.18.0.1 - - [26/Nov/2026:04:02:18 +0000] \"GET /healthz HTTP/1.1\" 200 2 \"-\" \"curl/8.5.0\""},
            "attributes": [
                string("log.iostream", "stderr"),
                {"key": "oneuptime.severity.inferred", "value": {"boolValue": true}},
            ],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 9,
            "severityText": "INFO",
            "body": {"stringValue": "INFO  [alembic.runtime.migration] Running upgrade 20260101 -> 20260201"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 0,
            "severityText": "",
            "body": {"stringValue": "All migrations have been successfully applied."},
            "attributes": [
                string("log.iostream", "stderr"),
                {"key": "oneuptime.severity.inferred", "value": {"boolValue": true}},
            ],
        }),
        // 2. Legacy / external collector sending stream-inferred stderr as ERROR with
        //    `oneuptime.severity.inferred = true`: Path B must NOT create a TelemetryException.
        json!({
            "timeUnixNano": ts,
            "severityNumber": 17,
            "severityText": "ERROR",
            "body": {"stringValue": "Error: inferred stderr chatter\n    at probe (/app/healthcheck.js:12:4)"},
            "attributes": [
                string("log.iostream", "stderr"),
                {"key": "oneuptime.severity.inferred", "value": {"boolValue": true}},
            ],
        }),
    ];

    let benign_payload = json!({
        "resourceLogs": [{
            "resource": {"attributes": [string("service.name", "compose-stack")]},
            "scopeLogs": [{"scope": {"name": "oneuptime.docker-agent"}, "logRecords": benign_records}],
        }],
    });
    h.ingest_logs(&benign_payload).await?;

    let stored_logs = h.rows(TABLE_LOG_V3).await?;
    assert_eq!(stored_logs.len(), 10);
    // The 9 benign container records stay below Error severity.
    for row in &stored_logs[..9] {
        let sev_num = row["severityNumber"].as_i64().unwrap_or(99);
        assert!(
            sev_num < 17,
            "benign stderr line indexed at Error/Fatal: {row}"
        );
    }
    // Zero exceptions extracted from benign stderr lines or stream-inferred ERROR records.
    assert!(
        h.rows(TABLE_EXCEPTION_V3).await?.is_empty(),
        "benign or stream-inferred stderr logs must not create exception rows"
    );
    assert!(
        h.issues().await?.is_empty(),
        "benign or stream-inferred stderr logs must not create TelemetryException groups"
    );

    // 3. Real uncaught exceptions & stack traces on stderr (explicitly parsed as ERROR/FATAL,
    //    without `oneuptime.severity.inferred = true`), PLUS explicit `exception.*` attributes
    //    (Path A) MUST still extract exceptions!
    let real_crash_records = vec![
        json!({
            "timeUnixNano": ts,
            "severityNumber": 17,
            "severityText": "ERROR",
            "body": {"stringValue": "Traceback (most recent call last):\n  File \"/app/worker.py\", line 42, in process\n    raise ValueError(\"bad payload\")\nValueError: bad payload"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 17,
            "severityText": "ERROR",
            "body": {"stringValue": "TypeError: Cannot read properties of undefined (reading 'id')\n    at handler (/app/server.js:88:11)"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        json!({
            "timeUnixNano": ts,
            "severityNumber": 21,
            "severityText": "PANIC",
            "body": {"stringValue": "panic: nil pointer dereference\n\ngoroutine 1 [running]:\nmain.handle()\n\t/app/main.go:29 +0x1a"},
            "attributes": [string("log.iostream", "stderr")],
        }),
        // Path A: Explicit `exception.*` attributes always extract even if inferred is set.
        json!({
            "timeUnixNano": ts,
            "severityNumber": 17,
            "severityText": "ERROR",
            "body": {"stringValue": "explicit sdk exception"},
            "attributes": [
                string("log.iostream", "stderr"),
                {"key": "oneuptime.severity.inferred", "value": {"boolValue": true}},
                string("exception.type", "RuntimeError"),
                string("exception.message", "explicit crash"),
                string("exception.stacktrace", "RuntimeError: explicit crash\n    at run (/app/sdk.js:5:2)"),
            ],
        }),
    ];

    let crash_payload = json!({
        "resourceLogs": [{
            "resource": {"attributes": [string("service.name", "compose-stack")]},
            "scopeLogs": [{"scope": {"name": "oneuptime.docker-agent"}, "logRecords": real_crash_records}],
        }],
    });
    h.ingest_logs(&crash_payload).await?;

    let exc_rows = h.rows(TABLE_EXCEPTION_V3).await?;
    assert_eq!(exc_rows.len(), 4, "{exc_rows:#?}");
    let mut issues = h.issues().await?;
    issues.sort();
    assert_eq!(
        issues,
        vec![
            "Cannot read properties of undefined (reading 'id')".to_string(),
            "bad payload".to_string(),
            "explicit crash".to_string(),
            "nil pointer dereference".to_string(),
        ]
    );
    Ok(())
}
