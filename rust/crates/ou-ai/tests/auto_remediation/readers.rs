//! What a run nobody asked for reads (#17974, Node's `AIInvestigationEngineReadAudience` and
//! `EngineRunsReadForTheirReaders` tests): everyone who may see an incident, an alert or an
//! insight reads what OneUptime AI writes on it, so an investigation, a fix and the triage of an
//! insight tell only what all of them may read. Each runs as the server's worker runs it, over
//! PostgreSQL and ClickHouse, with a model that calls every tool it is offered.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    execute_queued_ai_run, ClickHouseQueryClient, HttpClickHouseQueryClient, LLMToolCall,
    MessageRole, PgAiRunLimitsReader, QueuedRunServices, StopReason,
    AI_CONFIDENCE_CLASSIFICATION_FEATURE, AI_INVESTIGATION_TLDR_FEATURE,
};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::DbError;
use ou_testkit::TestClickHouseDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::command_rounds::{link_cluster_to_incident, seed_cluster, FakeAgent};
use crate::support::{TestResult, World};

/// The service that is the payments team's alone, in everything it is named by.
const SET_APART: &str = "payroll";
/// Shows only in what counts its logs.
const ITS_SEVERITY: &str = "Fatal";
/// Shows only in what counts its metrics.
const ITS_READING: &str = "987654";
/// In the titles of a private incident and a private alert.
const PRIVATE: &str = "Merger";
const TRACES: [&str; 2] = [
    "0af7651916cd43dd8448eb211c80319c",
    "4bf92f3577b34da6a3ce929d0e0e4736",
];
/// The tables the tools read.
const TABLES: [&str; 12] = [
    "SpanItemV3",
    "ExceptionItemV3",
    "RumSessionV1",
    "LogItemV3",
    "MetricItemV3",
    "MetricBaselineHourly",
    "ProfileItemV3",
    "ProfileSampleItemV3",
    "ProfileStackV1",
    "SecurityEventItemV1",
    "ChangeEventV1",
    "ThreatIntelIndicatorItemV1",
];

/// How a team is kept from what is the payments team's.
#[derive(Debug, Clone, Copy)]
enum Narrowing {
    /// Its role reads only what carries its label.
    ByLabel,
    /// Its role reads only what its members own.
    ByOwner,
}

/// What a run is about.
#[derive(Debug, Clone, Copy)]
enum Run {
    Investigation,
    InsightTriage,
    Fix,
}

const EVERY_RUN: [Run; 3] = [Run::Investigation, Run::InsightTriage, Run::Fix];

/// A shop with two services that send the same telemetry: `checkout`, which nobody set apart, and
/// `payroll`, which the payments team owns and which carries its label.
struct Shop {
    world: World,
    // Dropped with the test, and its database with it.
    _database: TestClickHouseDatabase,
    clickhouse: ClickHouseClient,
    reads: Arc<dyn ClickHouseQueryClient>,
    label: Uuid,
    team: Uuid,
    /// The calls of a tool that asks for one thing: for what is set apart, or private.
    asks: BTreeMap<&'static str, Vec<Value>>,
}

impl Shop {
    /// The shop, or none where the test has no database.
    async fn open() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        // What a metric is read from by the minute, and the view that fills it.
        let by_the_minute = ["MetricItemAggMV1m", "MetricItemAggMV1m_mv"];
        let tables = [&TABLES[..], &by_the_minute].concat();
        let Some((database, clickhouse)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&tables).await?
        else {
            return Ok(None);
        };
        let server = database.server();
        let reads: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            database.database(),
        )?);
        let (label, team) = (Uuid::new_v4(), Uuid::new_v4());
        let mut shop = Self {
            world,
            _database: database,
            clickhouse,
            reads,
            label,
            team,
            asks: BTreeMap::new(),
        };
        let project = shop.world.project_id;
        shop.run(format!(
            r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
               VALUES ('{label}', 1, '{project}', 'payments', 'payments', '#0000ff');
               INSERT INTO "Team" ("_id", version, "projectId", name, slug)
               VALUES ('{team}', 1, '{project}', 'Payments', 'payments');
               INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
               VALUES (1, '{project}', 'Operational', 'operational', '#22c55e', 1);"#
        ))
        .await?;
        for (name, trace) in ["checkout", SET_APART].into_iter().zip(TRACES) {
            shop.adds_service(name, trace).await?;
        }
        shop.adds_private_records().await?;
        shop.world.llm_provider().await?;
        Ok(Some(shop))
    }

    async fn run(&self, sql: String) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.world.pool)
            .await?;
        Ok(())
    }

    /// The service `name` with its monitor, host, runbook, incident, exception and insight, and
    /// one row of every telemetry.
    async fn adds_service(&mut self, name: &str, trace: &str) -> TestResult {
        let is_set_apart = name == SET_APART;
        let [service, monitor, host, runbook, exception, insight, incident, change] =
            std::array::from_fn(|_| Uuid::new_v4());
        let project = self.world.project_id;
        self.run(format!(
            r#"INSERT INTO "Service" ("_id", version, "projectId", name, slug)
               VALUES ('{service}', 1, '{project}', '{name}', '{service}');
               INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               SELECT '{monitor}', 1, '{project}', '{name}-api', '{monitor}', 'Manual', "_id"
               FROM "MonitorStatus" WHERE "projectId" = '{project}';
               INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier")
               VALUES ('{host}', 1, '{project}', '{name}-db', '{host}', '{name}-db');
               INSERT INTO "Runbook" ("_id", version, "projectId", name, slug, "isEnabled", steps)
               VALUES ('{runbook}', 1, '{project}', 'Restart {name}', '{runbook}', TRUE, '[]');
               INSERT INTO "TelemetryException" ("_id", version, "projectId", "primaryEntityId", "primaryEntityType", fingerprint, message, "exceptionType", "lastSeenAt", "firstSeenAt", "occuranceCount")
               VALUES ('{exception}', 1, '{project}', '{service}', 'OpenTelemetry', '{exception}', '{name} export failed', '{name}Error', now(), now(), 3);
               INSERT INTO "AIInsight" ("_id", version, "projectId", "insightType", status, severity, fingerprint, title, "detailMarkdown", "telemetryServiceId", "resourceType", "resourceId", "serviceName", "telemetryExceptionId", evidence, "firstSeenAt", "lastSeenAt", "occurrenceCount")
               VALUES ('{insight}', 1, '{project}', 'NewException', 'ActionRequired', 'High', '{insight}', 'New exception: {name} export failed', 'Seen 12 times in an hour.', '{service}', 'Service', '{service}', '{name}', '{exception}', '{{}}', now(), now(), 2);
               INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               SELECT '{incident}', 1, "projectId", '{name} export late', '{incident}', "currentIncidentStateId", "incidentSeverityId"
               FROM "Incident" WHERE "_id" = '{}';"#,
            self.world.incident_id
        ))
        .await?;
        if is_set_apart {
            let (label, team) = (self.label, self.team);
            let mut sql = String::new();
            for (table, column, id) in [
                ("Service", "serviceId", service),
                ("Monitor", "monitorId", monitor),
                ("Host", "hostId", host),
                ("Runbook", "runbookId", runbook),
                ("Incident", "incidentId", incident),
            ] {
                sql.push_str(&format!(
                    r#"INSERT INTO "{table}Label" ("{column}", "labelId") VALUES ('{id}', '{label}');
                       INSERT INTO "{table}OwnerTeam" (version, "projectId", "{column}", "teamId")
                       VALUES (1, '{project}', '{id}', '{team}');"#
                ));
            }
            self.run(sql).await?;
            for (tool, arguments) in [
                (
                    "query_resource_telemetry",
                    json!({ "resourceType": "Host", "resourceId": host, "signal": "logs" }),
                ),
                ("who_is_told", json!({ "monitor": monitor })),
                (
                    "find_code_for_exception",
                    json!({ "exceptionId": exception }),
                ),
                ("get_change_details", json!({ "changeId": change })),
                ("get_trace", json!({ "traceId": trace })),
            ] {
                self.asks.insert(tool, vec![arguments]);
            }
        }
        let at = Utc::now() - Duration::minutes(10);
        for (table, row) in telemetry(name, trace, change, at) {
            for owner in [service, host] {
                let mut row = row.clone();
                row.insert(
                    "_id".into(),
                    json!(if table == "ChangeEventV1" {
                        change
                    } else {
                        Uuid::new_v4()
                    }),
                );
                row.insert("projectId".into(), json!(project));
                row.insert("primaryEntityId".into(), json!(owner));
                row.insert("retentionDate".into(), json!("2099-01-01 00:00:00"));
                row.insert("createdAt".into(), json!(to_the_second(at)));
                let line = format!("{}\n", Value::Object(row));
                self.clickhouse
                    .insert_json_each_row_bytes(table, line.as_bytes())
                    .await?;
                if table == "ChangeEventV1" {
                    break;
                }
            }
        }
        Ok(())
    }

    /// An incident and an alert their owners alone may see.
    async fn adds_private_records(&mut self) -> TestResult {
        let (incident, alert) = (Uuid::new_v4(), Uuid::new_v4());
        self.run(format!(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "isPrivate")
               SELECT '{incident}', 1, "projectId", '{PRIVATE} documents exposed', '{incident}', "currentIncidentStateId", "incidentSeverityId", TRUE
               FROM "Incident" WHERE "_id" = '{}';
               INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "isPrivate")
               SELECT '{alert}', 1, "projectId", '{PRIVATE} documents read', "currentAlertStateId", "alertSeverityId", TRUE
               FROM "Alert" WHERE "_id" = '{}';"#,
            self.world.incident_id, self.world.alert_id
        ))
        .await?;
        for (tool, arguments) in [
            ("get_incident_timeline", json!({ "incidentId": incident })),
            ("get_alert_timeline", json!({ "alertId": alert })),
        ] {
            self.asks.insert(tool, vec![arguments]);
        }
        Ok(())
    }

    /// Keeps a team of the project from what is the payments team's.
    async fn narrows(&self, narrowing: Narrowing) -> TestResult {
        let (project, label, row) = (self.world.project_id, self.label, Uuid::new_v4());
        let scope = match narrowing {
            Narrowing::ByLabel => "All",
            Narrowing::ByOwner => "Owned",
        };
        let mut sql = format!(
            r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
               VALUES ('{row}', 1, '{project}', 'Developers', 'developers');
               INSERT INTO "TeamPermission" ("_id", version, "projectId", "teamId", permission, scope, "isBlockPermission")
               VALUES ('{row}', 1, '{project}', '{row}', 'ProjectMember', '{scope}', FALSE);"#
        );
        if matches!(narrowing, Narrowing::ByLabel) {
            sql.push_str(&format!(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ('{row}', '{label}');"#
            ));
        }
        self.run(sql).await
    }

    /// Queues `kind` of run and claims it.
    async fn starts(&self, kind: Run) -> TestResult<Uuid> {
        let world = &self.world;
        let run = match kind {
            Run::Investigation => {
                sqlx::query_scalar(
                    r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId")
                       VALUES (1, $1, 'Investigation', 'Queued', $2) RETURNING "_id""#,
                )
                .bind(world.project_id)
                .bind(world.incident_id)
                .fetch_one(&world.pool)
                .await?
            }
            Run::InsightTriage => {
                sqlx::query_scalar(
                    r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByAiInsightId")
                       SELECT 1, $1, 'Investigation', 'Queued', "_id" FROM "AIInsight"
                       WHERE "projectId" = $1 AND "serviceName" = 'checkout' RETURNING "_id""#,
                )
                .bind(world.project_id)
                .fetch_one(&world.pool)
                .await?
            }
            Run::Fix => {
                let rule = world.ai_rule("Incident", "Fix checkout").await?;
                let fix = world.planning_fix("Incident", rule).await?;
                let run = world.run_of(fix).await?;
                self.run(format!(
                    r#"UPDATE "AIRun" SET "triggeredByAutoRemediationSuggestionId" = '{fix}' WHERE "_id" = '{run}'"#
                ))
                .await?;
                run
            }
        };
        self.claims(run).await?;
        Ok(run)
    }

    async fn claims(&self, run: Uuid) -> TestResult {
        self.run(format!(
            r#"UPDATE "AIRun" SET status = 'Running', "startedAt" = now(), "lastHeartbeatAt" = now(),
                   "attemptCount" = COALESCE("attemptCount", 0) + 1
               WHERE "_id" = '{run}'"#
        ))
        .await
    }

    /// Works `run` as the server's worker does, and gives back what its model was told.
    async fn works(&self, run: Uuid) -> Told {
        let model = Arc::new(Curious {
            asks: self.asks.clone(),
            asked: Mutex::default(),
        });
        let services = QueuedRunServices {
            pool: self.world.pool.clone(),
            clickhouse: Some(Arc::clone(&self.reads)),
            project_llm: Arc::clone(&model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(PgAiRunLimitsReader::new(self.world.pool.clone())),
            external_mcp: None,
            model_service: None,
            remediation: Some(
                self.world
                    .services
                    .clone()
                    .with_clickhouse(Some(Arc::clone(&self.reads))),
            ),
            recording_sample_percent: 0,
        };
        let ended =
            execute_queued_ai_run(&services, Some(run), None, Some(self.world.project_id)).await;
        let asked = std::mem::take(&mut *model.asked.lock());
        Told {
            failure: ended.err(),
            ..Told::of(&asked)
        }
    }

    async fn status_of(&self, run: Uuid) -> TestResult<String> {
        Ok(
            sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
                .bind(run)
                .fetch_one(&self.world.pool)
                .await?,
        )
    }
}

fn to_the_second(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// A row of every telemetry of the service `name`.
fn telemetry(
    name: &str,
    trace: &str,
    change: Uuid,
    at: DateTime<Utc>,
) -> Vec<(&'static str, Map<String, Value>)> {
    let is_set_apart = name == SET_APART;
    let time = at.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
    let nanos = at.timestamp_nanos_opt().unwrap_or_default();
    let severity = if is_set_apart { ITS_SEVERITY } else { "Error" };
    let reading = if is_set_apart { 987_654.0 } else { 12.5 };
    let rows = [
        (
            "SpanItemV3",
            json!({
                "startTime": time, "endTime": time, "startTimeUnixNano": nanos,
                "endTimeUnixNano": nanos + 40_000_000, "durationUnixNano": 40_000_000,
                "traceId": trace, "spanId": &trace[..16], "statusCode": 2, "statusMessage": "",
                "name": format!("GET /{name}"), "kind": "SPAN_KIND_SERVER", "hasException": true,
                "isRootSpan": true, "events": "[]", "links": "[]", "entityKeys": [],
                "attributes": { "feature_flag.key": format!("{name}_v2"), "feature_flag.variant": "on" },
            }),
        ),
        (
            "LogItemV3",
            json!({
                "time": time, "timeUnixNano": nanos, "severityText": severity,
                "severityNumber": 17, "body": format!("{name} export failed"),
                "traceId": trace, "attributes": {}, "entityKeys": [],
            }),
        ),
        (
            "MetricItemV3",
            json!({ "name": "queue.depth", "time": time, "timeUnixNano": nanos, "value": reading }),
        ),
        (
            "MetricItemV3",
            json!({ "name": format!("{name}.exports"), "time": time, "timeUnixNano": nanos, "value": reading }),
        ),
        (
            "ProfileItemV3",
            json!({
                "profileId": trace, "startTime": time, "endTime": time,
                "startTimeUnixNano": nanos, "endTimeUnixNano": nanos,
                "durationNano": 10_000_000_000_u64, "profileType": "cpu", "unit": "nanoseconds",
                "sampleCount": 40, "attributes": {}, "entityKeys": [],
            }),
        ),
        (
            "ProfileSampleItemV3",
            json!({
                "profileId": trace, "time": time, "timeUnixNano": nanos,
                // Each service has a function of its own, called by one that both share.
                "stacktrace": [format!("hot_path@src/{name}.rs:10"), "serve@src/server.rs:3"],
                "stacktraceHash": trace, "frameTypes": ["native", "native"], "value": 42,
                "profileType": "cpu", "labels": {}, "entityKeys": [],
            }),
        ),
        (
            "SecurityEventItemV1",
            json!({
                "time": time, "className": "Authentication", "severityName": "High",
                "message": format!("five failed sign-ins to {name}"), "attributes": {},
            }),
        ),
        (
            "ChangeEventV1",
            json!({
                "_id": change, "time": time, "eventType": "Deployment",
                "title": format!("{name} 2.4.1"), "description": format!("{name} was released"),
                "attributes": {},
            }),
        ),
    ];
    rows.into_iter()
        .filter_map(|(table, row)| match row {
            Value::Object(row) => Some((table, row)),
            _ => None,
        })
        .collect()
}

/// A model that calls every tool it is offered in its first answer, and then reports.
#[derive(Debug)]
struct Curious {
    asks: BTreeMap<&'static str, Vec<Value>>,
    asked: Mutex<Vec<AiLogRequest>>,
}

impl Curious {
    /// The calls of `tool`: none names what is set apart or private by its name, so an answer
    /// that does had it from the project.
    fn calls_of(&self, tool: &str) -> Vec<Value> {
        if let Some(calls) = self.asks.get(tool) {
            return calls.clone();
        }
        let arguments = match tool {
            "lookup_context" => {
                return vec![
                    json!({ "type": "services" }),
                    json!({ "type": "metricNames" }),
                    json!({ "type": "attributeKeys", "telemetryType": "Trace" }),
                ]
            }
            "query_telemetry_resources" => {
                return vec![
                    json!({ "resourceType": "Host" }),
                    json!({ "resourceType": "KubernetesCluster" }),
                ]
            }
            "search_incidents" => json!({ "searchText": "export" }),
            "search_alerts" => json!({ "searchText": "documents" }),
            "query_metrics" => json!({ "metricName": "queue.depth", "aggregationType": "Max" }),
            "baseline_anomaly" => json!({ "metricName": "queue.depth" }),
            "get_profile_function" => json!({ "functionName": "serve" }),
            "lookup_threat_intel" | "security_entity_activity" => {
                json!({ "values": ["203.0.113.7"] })
            }
            "search_docs" | "find_dashboard_page" | "search_code" => {
                json!({ "query": "status page" })
            }
            "read_docs" => json!({ "page": "monitor/website-monitor" }),
            "read_code_file" => json!({ "filePath": "src/main.rs" }),
            "get_data_table_freshness" | "get_data_table_lineage" => json!({ "table": "orders" }),
            "query_network_transceivers" => json!({ "networkDeviceId": Uuid::new_v4() }),
            "query_cloud_resource" => json!({ "cloudResourceId": Uuid::new_v4() }),
            _ => json!({}),
        };
        vec![arguments]
    }
}

#[async_trait]
impl ProjectLlm for Curious {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let is_first = !request
            .messages
            .iter()
            .any(|message| message.role == MessageRole::Tool);
        let calls: Vec<LLMToolCall> = request
            .tools
            .iter()
            .flatten()
            .filter(|_| is_first)
            .flat_map(|tool| {
                let calls = self.calls_of(&tool.name).into_iter().enumerate();
                calls.map(|(index, arguments)| LLMToolCall {
                    id: format!("{}/{index}", tool.name),
                    name: tool.name.clone(),
                    arguments: arguments.as_object().cloned().unwrap_or_default(),
                    arguments_parse_error: None,
                })
            })
            .collect();
        let content = match request.feature.as_str() {
            _ if !calls.is_empty() => "",
            AI_INVESTIGATION_TLDR_FEATURE => "Checkout is down.",
            AI_CONFIDENCE_CLASSIFICATION_FEATURE => "NO_CODE_FIX",
            _ => "**Summary**: Checkout is down.\n\nClassification: expected-denial\nSelectedRunbook: none",
        };
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.model_name = Some("shop-model".to_string());
        self.asked.lock().push(request);
        Ok(AiLogResponse {
            content: content.to_string(),
            stop_reason: Some(if calls.is_empty() {
                StopReason::Stop
            } else {
                StopReason::ToolUse
            }),
            tool_calls: (!calls.is_empty()).then_some(calls),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// What the model of a run was told.
#[derive(Debug, Default)]
struct Told {
    /// Why the run did not end well.
    failure: Option<String>,
    /// Before it called a tool.
    first: String,
    /// What each call was answered, by its tool.
    answers: Vec<(String, String)>,
}

impl Told {
    fn of(asked: &[AiLogRequest]) -> Self {
        let first = asked.first().map(|request| {
            let texts = request.messages.iter().map(|sent| sent.content.as_str());
            texts.collect::<Vec<_>>().join("\n")
        });
        let answers = asked.get(1).map(|request| {
            let tools = request
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::Tool);
            tools
                .map(|message| {
                    let call = message.tool_call_id.clone().unwrap_or_default();
                    let tool = call.split('/').next().unwrap_or_default().to_string();
                    (tool, message.content.clone())
                })
                .collect()
        });
        Self {
            failure: None,
            first: first.unwrap_or_default(),
            answers: answers.unwrap_or_default(),
        }
    }

    /// The tools whose answers have `word` in them, whatever its case, each once.
    fn tools_that_say(&self, word: &str) -> Vec<&str> {
        let word = word.to_lowercase();
        let mut tools: Vec<&str> = self
            .answers
            .iter()
            .filter(|(_, answer)| answer.to_lowercase().contains(&word))
            .map(|(tool, _)| tool.as_str())
            .collect();
        tools.dedup();
        tools
    }

    /// All that `tool` answered.
    fn answer(&self, tool: &str) -> String {
        let answers = self.answers.iter().filter(|(name, _)| name == tool);
        answers
            .map(|(_, answer)| answer.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The tools that tell of each of the shop's services, in a project that keeps nobody from any.
const TELL_OF_A_SERVICE: [&str; 16] = [
    "lookup_context",
    "query_incidents",
    "search_incidents",
    "query_monitors",
    "query_telemetry_resources",
    "query_runbooks",
    "query_ai_insights",
    "top_exceptions",
    "search_logs",
    "query_traces",
    "get_trace",
    "search_security_events",
    "get_profile_hotspots",
    "recent_changes",
    "get_change_details",
    "query_feature_flag_impact",
];

/// The same run in a project of each sort: what a narrowed one is not told of is there.
async fn tells_nothing_set_apart(kind: Run, narrowing: Narrowing) -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::open().await?);
    shop.narrows(narrowing).await?;
    let run = shop.starts(kind).await?;
    let told = shop.works(run).await;
    assert_eq!(shop.status_of(run).await?, "Completed", "{told:?}");
    assert!(told.first.contains("heckout"), "{}", told.first);
    for word in [SET_APART, ITS_SEVERITY, ITS_READING, PRIVATE] {
        assert_eq!(told.tools_that_say(word), [""; 0], "{kind:?}: {word}");
        assert!(!told.first.to_lowercase().contains(&word.to_lowercase()));
    }
    // What nobody set apart is read, and counted alone.
    for (tool, said) in [
        ("lookup_context", "checkout"),
        ("query_incidents", "checkout export late"),
        ("query_monitors", "checkout-api"),
        ("query_telemetry_resources", "checkout-db"),
        ("query_runbooks", "Restart checkout"),
        ("query_ai_insights", "checkout export failed"),
        ("top_exceptions", "checkout export failed"),
        ("search_logs", "checkout export failed"),
        ("query_traces", "GET /checkout"),
        ("query_metrics", "12.5"),
        ("get_profile_hotspots", "src/checkout.rs"),
        // Half of what both services spent in the function.
        ("get_profile_function", r#""totalValue":84"#),
        ("recent_changes", "checkout 2.4.1"),
    ] {
        let answer = told.answer(tool);
        assert!(answer.contains(said), "{kind:?}: {tool}: {answer}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_tells_nothing_a_label_keeps_from_a_reader_of_its_report() -> TestResult {
    tells_nothing_set_apart(Run::Investigation, Narrowing::ByLabel).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_tells_nothing_an_owner_keeps_from_a_reader_of_its_report() -> TestResult {
    tells_nothing_set_apart(Run::Investigation, Narrowing::ByOwner).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_triage_of_an_insight_tells_nothing_an_owner_keeps_from_a_reader_of_it() -> TestResult {
    tells_nothing_set_apart(Run::InsightTriage, Narrowing::ByOwner).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_tells_nothing_a_label_keeps_from_a_reader_of_its_reasons() -> TestResult {
    tells_nothing_set_apart(Run::Fix, Narrowing::ByLabel).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_that_keeps_nobody_from_anything_is_read_whole_but_for_private_records(
) -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::open().await?);
    for kind in EVERY_RUN {
        let run = shop.starts(kind).await?;
        let told = shop.works(run).await;
        for name in ["checkout", SET_APART] {
            let tell = told.tools_that_say(name);
            for tool in TELL_OF_A_SERVICE {
                // The answers of these two are about the payroll alone: it was asked for.
                let is_of_one = ["get_trace", "get_change_details"];
                if name == SET_APART || !is_of_one.contains(&tool) {
                    assert!(
                        tell.contains(&tool),
                        "{kind:?}: {tool}: {}",
                        told.answer(tool)
                    );
                }
            }
        }
        for (tool, said) in [
            ("log_histogram", ITS_SEVERITY),
            // It counts the logs of the payroll's host, and does not name it.
            ("query_resource_telemetry", ITS_SEVERITY),
            ("query_metrics", ITS_READING),
            // The function stands in a file of each service: one is told of, out of all there is.
            ("get_profile_function", r#""windowTotal":168"#),
        ] {
            assert!(told.answer(tool).contains(said), "{kind:?}: {tool}");
        }
        assert_eq!(told.tools_that_say(PRIVATE), [""; 0], "{kind:?}");
        assert!(!told.first.contains(PRIVATE), "{}", told.first);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_incident_names_itself_is_read_whatever_label_it_carries() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::open().await?);
    shop.narrows(Narrowing::ByLabel).await?;
    let incident = shop.world.incident_id;
    shop.run(format!(
        r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
           SELECT '{incident}', "_id" FROM "Monitor" WHERE name = '{SET_APART}-api';
           INSERT INTO "IncidentHost" ("incidentId", "hostId")
           SELECT '{incident}', "_id" FROM "Host" WHERE name = '{SET_APART}-db';"#
    ))
    .await?;
    for kind in [Run::Investigation, Run::Fix] {
        let run = shop.starts(kind).await?;
        let told = shop.works(run).await;
        for (tool, said) in [
            ("query_monitors", "payroll-api"),
            ("query_telemetry_resources", "payroll-db"),
            // The host's own telemetry.
            ("search_logs", "payroll export failed"),
            ("query_resource_telemetry", ITS_SEVERITY),
        ] {
            let answer = told.answer(tool);
            let failure = &told.failure;
            assert!(
                answer.contains(said),
                "{kind:?}: {failure:?}: {tool}: {answer}"
            );
        }
        // It names no other of the payments team's.
        for (tool, kept) in [
            ("lookup_context", "name=payroll"),
            ("query_incidents", "payroll export late"),
            ("top_exceptions", "payroll export failed"),
        ] {
            let answer = told.answer(tool);
            assert!(!answer.contains(kept), "{kind:?}: {tool}: {answer}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_of_commands_reads_the_cluster_it_acts_on_and_no_other_that_is_set_apart(
) -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::open().await?);
    shop.narrows(Narrowing::ByLabel).await?;
    let (world, label) = (&shop.world, shop.label);
    let posture = json!({ "inCluster": true, "allowWrites": true, "writeNamespaces": ["shop"] });
    let (acted_on, _) = seed_cluster(world, "prod-eu", "RequireApproval", posture.clone()).await?;
    let (other, _) = seed_cluster(world, "prod-ledger", "RequireApproval", posture).await?;
    link_cluster_to_incident(&world.pool, world.incident_id, acted_on).await?;
    shop.run(format!(
        r#"INSERT INTO "KubernetesClusterLabel" ("kubernetesClusterId", "labelId")
           VALUES ('{acted_on}', '{label}'), ('{other}', '{label}');"#
    ))
    .await?;
    ou_ai::evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let run: Uuid = sqlx::query_scalar(
        r#"SELECT "aiRunId" FROM "AutoRemediationSuggestion" WHERE "kubernetesClusterId" = $1"#,
    )
    .bind(acted_on)
    .fetch_one(&world.pool)
    .await?;
    // The cluster is taken off the incident: what a round acts on is read all the same.
    shop.run(format!(
        r#"DELETE FROM "IncidentKubernetesCluster" WHERE "kubernetesClusterId" = '{acted_on}'"#
    ))
    .await?;
    shop.claims(run).await?;
    let told = shop.works(run).await;
    let resources = told.answer("query_telemetry_resources");
    assert!(resources.contains("prod-eu"), "{told:?}");
    assert_eq!(told.tools_that_say("prod-ledger"), [""; 0]);
    assert_eq!(told.tools_that_say(SET_APART), [""; 0]);
    Ok(())
}

/// The incident is about a monitor that watches two clusters, one of them the payments team's; a
/// third is linked to nothing. Each of them has an agent that would run what it is told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_commands_of_an_investigation_reach_only_the_linked_clusters_every_reader_may_see(
) -> TestResult {
    let mut shop = ou_testkit::or_skip!(Shop::open().await?);
    shop.narrows(Narrowing::ByLabel).await?;
    let mut clusters = Vec::new();
    for name in ["prod-us", "prod-ledger", "prod-eu"] {
        let (cluster, agent) = seed_cluster(&shop.world, name, "Disabled", json!({})).await?;
        let (pool, project) = (shop.world.pool.clone(), shop.world.project_id);
        let agent = FakeAgent::spawn(pool, project, "targetKubernetesAiAgentId", agent, None);
        clusters.push((cluster, agent));
    }
    let watches = |cluster: &str| json!({ "value": { "kubernetesMonitor": { "clusterIdentifier": cluster } } });
    let steps = json!({ "_type": "MonitorSteps", "value": {
        "monitorStepsInstanceArray": [watches("prod-us"), watches("prod-ledger")]
    } });
    let (incident, label) = (shop.world.incident_id, shop.label);
    shop.run(format!(
        r#"UPDATE "Monitor" SET "monitorType" = 'Kubernetes', "monitorSteps" = '{steps}' WHERE name = 'checkout-api';
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
           SELECT '{incident}', "_id" FROM "Monitor" WHERE name = 'checkout-api';
           INSERT INTO "KubernetesClusterLabel" ("kubernetesClusterId", "labelId")
           SELECT "_id", '{label}' FROM "KubernetesCluster" WHERE name = 'prod-ledger';"#
    ))
    .await?;
    let look = |(cluster, _): &(Uuid, FakeAgent)| json!({ "clusterId": cluster, "command": "kubectl get pods", "rationale": "See the pods" });
    shop.asks
        .insert("run_kubectl", clusters.iter().map(look).collect());

    let run = shop.starts(Run::Investigation).await?;
    let told = shop.works(run).await;
    let listed = told.answer("list_command_targets");
    assert!(told.first.contains("Cluster \"prod-us\""), "{told:?}");
    assert!(listed.contains("prod-us"), "{listed}");
    for other in ["prod-ledger", "prod-eu"] {
        assert!(!told.first.contains(other), "{}", told.first);
        assert!(!listed.contains(other), "{listed}");
    }
    let ran: Vec<Vec<String>> = clusters
        .iter()
        .map(|(_, agent)| agent.ran_scripts())
        .collect();
    assert_eq!(ran, [vec!["kubectl get pods".to_string()], vec![], vec![]]);
    let answers: Vec<&String> = told
        .answers
        .iter()
        .filter(|(tool, _)| tool == "run_kubectl")
        .map(|(_, answer)| answer)
        .collect();
    let refusal = "clusterId is not one of the clusters OneUptime AI may inspect for this signal.";
    let refused: Vec<bool> = answers
        .iter()
        .map(|answer| answer.contains(refusal))
        .collect();
    assert_eq!(refused, [false, true, true], "{answers:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_whose_readers_are_not_known_reads_nothing_and_is_tried_again() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::open().await?);
    shop.narrows(Narrowing::ByLabel).await?;
    for kind in EVERY_RUN {
        let run = shop.starts(kind).await?;
        shop.run(r#"ALTER TABLE "TeamPermissionLabel" RENAME TO "Away""#.to_string())
            .await?;
        let told = shop.works(run).await;
        shop.run(r#"ALTER TABLE "Away" RENAME TO "TeamPermissionLabel""#.to_string())
            .await?;
        assert_eq!(shop.status_of(run).await?, "Queued", "{kind:?}");
        assert!(told.first.is_empty(), "{kind:?}: {}", told.first);

        shop.claims(run).await?;
        let told = shop.works(run).await;
        assert_eq!(
            shop.status_of(run).await?,
            "Completed",
            "{kind:?}: {told:?}"
        );
        assert_eq!(told.tools_that_say(SET_APART), [""; 0], "{kind:?}");
    }
    Ok(())
}
