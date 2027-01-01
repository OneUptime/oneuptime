//! The syslog a probe forwards is filed and read as every other log is (#15311), as Node's
//! `ProbeSyslogIngestService` filed and read it: under a telemetry service named after its
//! device (`network-devices` for a line from no device), through its project's drop filters,
//! scrub rules - the syslog raw copies put together again - and pipelines, kept for the
//! project's and the service's retention, and refused for the probe to send again when the
//! project's scrub rules, its devices or their services cannot be read. So are the flows that a
//! probe forwards when their devices cannot be read (#17828).

use crate::ingestion_budgets::NotingGate;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, NaiveDateTime, Utc};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_ingest::auth::MemoryIngestBuffer;
use ou_ingest::probe_ingest::{
    self, ProbeIngestState, ProbeRecord, PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE,
    PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
};
use ou_ingest::probe_work::PgProbeWorkStore;
use ou_monitor::monitor_keys::KeySecrets;
use ou_runtime::app_metrics::telemetry_ingest::REJECTED_COUNT;
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_http::{
    InMemoryPipelineConfigProvider, OtlpIngestService, ProjectPipelineConfig,
};
use ou_telemetry::pipelines::{
    CategoryRule, DropFilterAction, DropFilterRule, InMemoryScrubRuleStore, LogPipeline,
    LogPipelineProcessor, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule,
    SeverityMapping,
};
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROBE_KEY: &str = "site-probe-key";
const SWITCH_ADDRESS: &str = "10.20.0.1";

/// A project with a probe that polls one switch, `core-sw-1`, and the probe's routes on them.
struct Site {
    _db: ou_testkit::TestPgDatabase,
    _wal: TempDir,
    pool: PgPool,
    project_id: Uuid,
    probe_id: Uuid,
    switch_id: Uuid,
    scrub_rules: Arc<InMemoryScrubRuleStore>,
    pipelines: Arc<InMemoryPipelineConfigProvider>,
    budgets: Arc<NotingGate>,
    buffer: Arc<MemoryIngestBuffer>,
    app: axum::Router,
}

async fn site() -> Result<Option<Site>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Syslog', $2)"#,
    )
    .bind(project_id)
    .bind(format!("syslog-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
           VALUES ($1, 1, $2, 'Site Probe', $3, $4, '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(format!("site-probe-{probe_id}"))
    .bind(PROBE_KEY)
    .execute(&pool)
    .await?;
    let switch = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "probeId")
           VALUES ($1, 1, $2, 'core-sw-1', $3, $4, $5)"#,
    )
    .bind(switch)
    .bind(project_id)
    .bind(format!("core-sw-1-{switch}"))
    .bind(SWITCH_ADDRESS)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let scrub_rules = Arc::new(InMemoryScrubRuleStore::new());
    let pipelines = Arc::new(InMemoryPipelineConfigProvider::new());
    let wal = tempfile::tempdir()?;
    let otlp = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::clone(&scrub_rules) as _,
        pipeline_config: Arc::clone(&pipelines) as _,
        wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(wal.path()),
        ))?),
        encryption_secret: "probe-syslog-secret".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            Arc::new(LocalCacheBackend::new(1_000)),
        )),
    });
    let budgets = Arc::new(NotingGate::default());
    let (state, _jobs, buffer) = ProbeIngestState::in_memory();
    let state = state
        .with_budget_gate(Arc::clone(&budgets) as _)
        .with_work_store(PgProbeWorkStore::new(
            pool.clone(),
            KeySecrets::new("probe-syslog-secret".to_string(), None),
        ))
        .with_otlp_service(otlp);
    state.register_probe(ProbeRecord {
        id: probe_id.to_string(),
        key: PROBE_KEY.to_string(),
        project_id: Some(project_id.to_string()),
        name: "Site Probe".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    Ok(Some(Site {
        _db: db,
        _wal: wal,
        pool,
        project_id,
        probe_id,
        switch_id: switch,
        scrub_rules,
        pipelines,
        budgets,
        buffer,
        app: probe_ingest::router(state),
    }))
}

/// A message as the probe posts it: the line it heard, and what it read of it.
fn heard(address: &str, line: &str, message: &str) -> Value {
    json!({
        "sourceIpAddress": address,
        "facility": 4,
        "severity": 6,
        "message": message,
        "raw": line,
        "receivedAt": Utc::now().to_rfc3339(),
    })
}

impl Site {
    async fn forward(
        &self,
        messages: Vec<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post("/probe/syslog", "syslogMessages", messages).await
    }

    async fn post(
        &self,
        route: &str,
        field: &str,
        items: Vec<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let body = json!({
            "probeId": self.probe_id.to_string(),
            "probeKey": PROBE_KEY,
            field: items,
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri(route)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let bytes = response.into_body().collect().await?.to_bytes();
        let mut answer: Value = serde_json::from_slice(&bytes)?;
        if let Some(retry_after) = retry_after {
            answer["retryAfter"] = json!(retry_after);
        }
        Ok((status, answer))
    }

    /// The `Service` row of the project called `name`.
    async fn service(&self, name: &str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "Service" WHERE "projectId" = $1 AND "name" = $2"#,
        )
        .bind(self.project_id)
        .bind(name)
        .fetch_one(&self.pool)
        .await
    }
}

fn text<'a>(row: &'a Value, attribute: &str) -> Option<&'a str> {
    row["attributes"][attribute].as_str()
}

fn retention_date(row: &Value) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    let text = row["retentionDate"].as_str().ok_or("a retention date")?;
    Ok(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")?.and_utc())
}

#[tokio::test]
async fn a_probes_syslog_is_filed_under_its_devices_service_and_read_by_the_projects_rules(
) -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    let project = site.project_id.to_string();
    // What the project keeps, drops and names: its logs for thirty days, no health check,
    // and a failed fan as an event of its own.
    site.pipelines.set_config(
        project.clone(),
        ProjectPipelineConfig {
            retention_days: 30,
            log_drop_filters: vec![DropFilterRule {
                id: "f-1".to_string(),
                name: "Health checks".to_string(),
                filter_query: "body LIKE '%health check%'".to_string(),
                action: DropFilterAction::Drop,
                sample_percentage: None,
                sort_order: 1,
            }],
            log_pipelines: vec![LogPipeline {
                id: "p-1".to_string(),
                name: "Fans".to_string(),
                filter_query: String::new(),
                sort_order: 1,
                processors: vec![LogPipelineProcessor::CategoryProcessor {
                    target_key: "event.name".to_string(),
                    categories: vec![CategoryRule {
                        name: "fan.failed".to_string(),
                        filter_query: "body LIKE '%fan failure%'".to_string(),
                    }],
                }],
            }],
            ..ProjectPipelineConfig::default()
        },
    );
    // And hides what any attribute names a secret.
    site.scrub_rules.set_log_rules(
        project.clone(),
        vec![ScrubRule {
            id: "s-1".to_string(),
            name: "Secrets".to_string(),
            pattern_type: ScrubPatternType::SensitiveKeys,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 1,
        }],
    );

    let login = r#"<38>1 2026-12-19T08:00:00Z core-sw-1 sshd - - [auth@32473 user="ada" password="s3cret"] login ok"#;
    let (status, answer) = site
        .forward(vec![
            heard(SWITCH_ADDRESS, login, "login ok"),
            heard(
                SWITCH_ADDRESS,
                "<38>Dec 19 08:00:01 core-sw-1 lb: health check ok",
                "health check ok",
            ),
            heard(
                SWITCH_ADDRESS,
                "<34>Dec 19 08:00:02 core-sw-1 env: fan failure on tray 2",
                "fan failure on tray 2",
            ),
            heard(
                "203.0.113.9",
                "<38>Dec 19 08:00:03 stranger app: hello",
                "hello",
            ),
        ])
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::OK, json!({"result": "processing"}))
    );

    // The health check was dropped; the rest stored.
    let rows = site.buffer.rows_for_table("LogItemV3");
    let bodies: Vec<&str> = rows.iter().filter_map(|row| row["body"].as_str()).collect();
    assert_eq!(bodies, ["login ok", "fan failure on tray 2", "hello"]);

    // Each under its service: the switch's own, and the shared one for no device.
    let switch_service = site.service("core-sw-1").await?;
    let shared_service = site.service("network-devices").await?;
    for (row, service, name) in [
        (&rows[0], &switch_service, "core-sw-1"),
        (&rows[1], &switch_service, "core-sw-1"),
        (&rows[2], &shared_service, "network-devices"),
    ] {
        assert_eq!(row["primaryEntityType"], "OpenTelemetry", "{row}");
        assert_eq!(row["primaryEntityId"], service.as_str(), "{row}");
        assert_eq!(text(row, "oneuptime.service.id"), Some(service.as_str()));
        assert_eq!(text(row, "oneuptime.service.name"), Some(name));
        let key = row["serviceEntityKey"].as_str().unwrap_or_default();
        assert!(!key.is_empty(), "{row}");
        assert_eq!(row["entityKeys"], json!([key]));
        // Kept for the project's thirty days.
        let kept_for = retention_date(row)? - Utc::now();
        assert!((29..=30).contains(&kept_for.num_days()), "{kept_for} {row}");
    }
    assert_eq!(text(&rows[2], "syslog.unmatched"), Some("true"));

    // The secret is hidden in its parameter and in the copy of the structured data alike.
    let login = &rows[0];
    assert_eq!(
        text(login, "syslog.structured.auth_32473.password"),
        Some("[REDACTED]")
    );
    assert_eq!(
        text(login, "syslog.structured.auth_32473.user"),
        Some("ada")
    );
    assert_eq!(
        text(login, "syslog.structured.raw"),
        Some(r#"[auth@32473 user="ada" password="[REDACTED\]"]"#)
    );
    assert!(!login.to_string().contains("s3cret"), "{login}");

    // The event the pipeline named is a network event of the switch.
    let fan = &rows[1];
    assert_eq!(text(fan, "event.name"), Some("fan.failed"));
    assert_eq!(text(fan, "event.domain"), Some("network"));
    assert_eq!(text(fan, "event.device"), Some("core-sw-1"));
    Ok(())
}

/// OneUptime reads the line that a probe heard once more. The line may be in any letters, and a
/// character of more than one byte may stand where a header has its month, its time or its tag:
/// it is stored as it was sent, and never the end of the process that reads it.
#[tokio::test]
async fn a_line_is_read_whichever_of_its_characters_takes_more_than_a_byte() -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    let templates = [
        "<13>The link went down and up again",
        "<13>Oct 11 22:14:15 core-sw su[421]: failed",
        "<13>Oct 11 22:14:15 kernel: link down",
        "<165>1 2026-12-11T22:14:15.003Z core-sw evntslog 47 ID47 [a@32473 iut=\"3\"] down",
        "Oct 11 22:14:15 CEF:0|Acme|Wall|1|100|Blocked|5|src=198.51.100.7 act=blocked",
    ];
    // What the probe puts for bytes that are no text is a character of three bytes too.
    let mut lines = Vec::new();
    for template in templates {
        for at in 0..template.len() {
            for character in ["é", "€", "\u{fffd}", "🔥"] {
                for end in [at, at + 1] {
                    let (before, after) = (&template[..at], &template[end..]);
                    lines.push(format!("{before}{character}{after}"));
                }
            }
        }
    }
    assert!(lines.contains(&"<13>Th€ link went down and up again".to_string()));
    for lines in lines.chunks(500) {
        let stored_before = site.buffer.rows_for_table("LogItemV3").len();
        let messages = lines.iter().map(|line| heard(SWITCH_ADDRESS, line, line));
        let (status, answer) = site.forward(messages.collect()).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let stored = site.buffer.rows_for_table("LogItemV3").len();
        assert_eq!(stored - stored_before, lines.len(), "{answer}");
    }
    Ok(())
}

/// The words for the device of an event that a pipeline named were written as they came, whatever
/// the scrub rules hid in the rest of the log; and the severity that the pipeline gave the log did
/// not decide how long it was kept.
#[tokio::test]
async fn an_event_that_a_pipeline_names_is_about_the_device_as_the_scrub_rules_leave_it(
) -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    let project = site.project_id.to_string();
    site.pipelines.set_config(
        project.clone(),
        ProjectPipelineConfig {
            retention_days: 30,
            project_retention_config: Some(json!({ "logs": { "bySeverity": { "Error": 80 } } })),
            log_pipelines: vec![LogPipeline {
                id: "p-1".to_string(),
                name: "Fans".to_string(),
                filter_query: String::new(),
                sort_order: 1,
                processors: vec![
                    LogPipelineProcessor::CategoryProcessor {
                        target_key: "event.name".to_string(),
                        categories: vec![CategoryRule {
                            name: "fan.failed".to_string(),
                            filter_query: "body LIKE '%fan failure%'".to_string(),
                        }],
                    },
                    LogPipelineProcessor::SeverityRemapper {
                        source_key: "event.name".to_string(),
                        mappings: vec![SeverityMapping {
                            match_value: "fan.failed".to_string(),
                            severity_text: "error".to_string(),
                        }],
                    },
                ],
            }],
            ..ProjectPipelineConfig::default()
        },
    );
    site.scrub_rules.set_log_rules(
        project,
        vec![ScrubRule {
            id: "s-1".to_string(),
            name: "Addresses".to_string(),
            pattern_type: ScrubPatternType::IpAddress,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 1,
        }],
    );

    // One that is not added yet, and says no name of its own.
    let (address, message) = ("203.0.113.9", "fan failure on tray 2");
    let line = format!("<38>{message}");
    let (status, _) = site.forward(vec![heard(address, &line, message)]).await?;
    assert_eq!(status, StatusCode::OK);
    let rows = site.buffer.rows_for_table("LogItemV3");
    let [fan] = rows.as_slice() else {
        return Err(format!("not one log: {rows:?}").into());
    };
    assert_eq!(text(fan, "event.name"), Some("fan.failed"));
    assert_eq!(text(fan, "event.domain"), Some("network"));
    assert_eq!(text(fan, "event.device"), Some("[REDACTED]"));
    assert!(!fan.to_string().contains(address), "{fan}");
    assert_eq!(fan["severityText"], "Error");
    let kept_for = retention_date(fan)? - Utc::now();
    assert!((79..=80).contains(&kept_for.num_days()), "{kept_for} {fan}");
    Ok(())
}

#[tokio::test]
async fn a_batch_whose_projects_scrub_rules_cannot_be_read_is_refused_for_the_probe_to_send_again(
) -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    site.scrub_rules
        .set_unreadable(site.project_id.to_string(), true);
    let (status, answer) = site
        .forward(vec![heard(
            SWITCH_ADDRESS,
            "<38>Dec 19 08:00:00 core-sw-1 sshd: login ok",
            "login ok",
        )])
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer["message"], PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE);
    assert_eq!(answer["retryAfter"], "5");
    assert!(site.buffer.rows_for_table("LogItemV3").is_empty());
    assert_eq!(
        REJECTED_COUNT.sum_of(&[
            ("telemetry.signal", "logs"),
            ("telemetry.surface", "probe-syslog"),
            ("reason", "scrub_rules_unreadable"),
        ]),
        1.0
    );

    // Once they can be, the batch the probe sends again is stored.
    site.scrub_rules
        .set_unreadable(site.project_id.to_string(), false);
    let (status, _) = site
        .forward(vec![heard(
            SWITCH_ADDRESS,
            "<38>Dec 19 08:00:00 core-sw-1 sshd: login ok",
            "login ok",
        )])
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(site.buffer.rows_for_table("LogItemV3").len(), 1);
    Ok(())
}

/// Its filters, its pipelines and how long it keeps its logs are read before them too (#18869).
#[tokio::test]
async fn a_batch_whose_projects_settings_cannot_be_read_is_refused_for_the_probe_to_send_again(
) -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    let project = site.project_id.to_string();
    let line = heard(
        SWITCH_ADDRESS,
        "<38>Dec 19 08:00:00 core-sw-1 sshd: login ok",
        "login ok",
    );
    site.pipelines.set_unreadable(&project, true);
    let (status, answer) = site.forward(vec![line.clone()]).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer["message"], PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE);
    assert_eq!(answer["retryAfter"], "5");
    assert!(site.buffer.rows_for_table("LogItemV3").is_empty());

    site.pipelines.set_unreadable(&project, false);
    let (status, _) = site.forward(vec![line]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(site.buffer.rows_for_table("LogItemV3").len(), 1);
    Ok(())
}

/// Issue #17828: a look-up that failed counted as an address that is no device, so what came in
/// meanwhile was filed under none for good, and the probe was told that it had arrived.
#[tokio::test]
async fn what_a_probe_forwards_is_refused_while_its_devices_cannot_be_looked_up() -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    let line = heard(
        SWITCH_ADDRESS,
        "<38>Dec 19 08:00:00 core-sw-1 sshd: login ok",
        "login ok",
    );
    let flow = json!({
        "exporterIpAddress": SWITCH_ADDRESS,
        "sourceIpAddress": "10.20.1.5",
        "destinationIpAddress": "10.20.2.8",
        "octets": 1500,
        "packets": 3,
    });
    let syslog = ("/probe/syslog", "syslogMessages", line);
    let flows = ("/probe/network-flow", "flowRecords", flow);
    let refusals = [
        PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
        PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE,
    ];
    // Only the devices of the project that a message may name, then the devices at all.
    for (goes, comes_back, refused) in [
        (
            r#"ALTER TABLE "NetworkDevice" RENAME COLUMN "serialNumber" TO "gone""#,
            r#"ALTER TABLE "NetworkDevice" RENAME COLUMN "gone" TO "serialNumber""#,
            1,
        ),
        (
            r#"ALTER TABLE "NetworkDevice" RENAME TO "NetworkDeviceGone""#,
            r#"ALTER TABLE "NetworkDeviceGone" RENAME TO "NetworkDevice""#,
            2,
        ),
    ] {
        sqlx::query(goes).execute(&site.pool).await?;
        for ((route, field, item), refusal) in
            [&syslog, &flows].into_iter().zip(refusals).take(refused)
        {
            let (status, answer) = site.post(route, field, vec![item.clone()]).await?;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{route}: {answer}");
            assert_eq!(answer["message"], refusal);
            assert_eq!(answer["retryAfter"], "5");
        }
        sqlx::query(comes_back).execute(&site.pool).await?;
    }
    assert!(site.buffer.rows_for_table("LogItemV3").is_empty());
    assert!(site.buffer.rows_for_table("NetworkFlowV1").is_empty());

    // What the probe sends again is filed under the switch.
    for (route, field, item) in [&syslog, &flows] {
        let (status, answer) = site.post(route, field, vec![item.clone()]).await?;
        assert_eq!(status, StatusCode::OK, "{route}: {answer}");
    }
    let logs = site.buffer.rows_for_table("LogItemV3");
    assert_eq!(logs.len(), 1);
    assert_eq!(text(&logs[0], "networkDevice.name"), Some("core-sw-1"));
    let flows = site.buffer.rows_for_table("NetworkFlowV1");
    assert_eq!(flows.len(), 1);
    assert_eq!(flows[0]["networkDeviceId"], site.switch_id.to_string());
    Ok(())
}

/// Issue #17828: the messages of a device whose service could not be looked up were skipped, and
/// the probe was told that they had arrived.
#[tokio::test]
async fn a_batch_whose_services_cannot_be_looked_up_is_refused_and_counts_nothing() -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    let line = "<38>Dec 19 08:00:00 core-sw-1 sshd: login ok";
    sqlx::query(r#"ALTER TABLE "Service" RENAME TO "ServiceGone""#)
        .execute(&site.pool)
        .await?;
    let (status, answer) = site
        .forward(vec![heard(SWITCH_ADDRESS, line, "login ok")])
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert_eq!(answer["message"], PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE);
    assert_eq!(answer["retryAfter"], "5");
    assert!(site.buffer.rows_for_table("LogItemV3").is_empty());
    // The probe sends it again: what the project's budget counted is given back.
    assert_eq!(site.budgets.settled(), [(line.len() as u64, 0)]);

    sqlx::query(r#"ALTER TABLE "ServiceGone" RENAME TO "Service""#)
        .execute(&site.pool)
        .await?;
    let (status, answer) = site
        .forward(vec![heard(SWITCH_ADDRESS, line, "login ok")])
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(site.buffer.rows_for_table("LogItemV3").len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_service_the_database_never_takes_does_not_hold_up_the_messages_of_the_others(
) -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    sqlx::query(r#"ALTER TABLE "Service" ADD CHECK ("name" <> 'core-sw-1')"#)
        .execute(&site.pool)
        .await?;
    let (status, answer) = site
        .forward(vec![
            heard(
                SWITCH_ADDRESS,
                "<38>Dec 19 08:00:00 core-sw-1 sshd: login ok",
                "login ok",
            ),
            heard(
                "203.0.113.9",
                "<38>Dec 19 08:00:03 stranger app: hello",
                "hello",
            ),
        ])
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let rows = site.buffer.rows_for_table("LogItemV3");
    let bodies: Vec<&str> = rows.iter().filter_map(|row| row["body"].as_str()).collect();
    assert_eq!(bodies, ["hello"]);
    Ok(())
}

#[tokio::test]
async fn what_is_no_message_a_probe_posts_is_skipped_and_the_rest_of_the_batch_is_stored(
) -> TestResult {
    let Some(site) = site().await? else {
        return Ok(());
    };
    // Node's `deserializeSyslogMessage`: an item that is no object, or that has no address, no
    // text, or no facility and severity, is no message.
    let (status, _) = site
        .forward(vec![
            json!(5),
            json!("  "),
            json!("<14>Dec 19 08:00:00 core-sw-1 app: a bare line"),
            json!({"other": 1}),
            json!({"sourceIpAddress": SWITCH_ADDRESS, "message": "no priority read"}),
            heard(
                SWITCH_ADDRESS,
                "<14>Dec 19 08:00:00 core-sw-1 app: kept",
                "kept",
            ),
        ])
        .await?;
    assert_eq!(status, StatusCode::OK);
    let rows = site.buffer.rows_for_table("LogItemV3");
    let bodies: Vec<&str> = rows.iter().filter_map(|row| row["body"].as_str()).collect();
    assert_eq!(bodies, ["kept"]);
    Ok(())
}
