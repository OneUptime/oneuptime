//! What an investigation's model is told before its first question, beside the record itself
//! (#16993), on PostgreSQL and ClickHouse: that the same happened before and what fixed it, the
//! infrastructure behind it and the alerts on it, the SLOs, what changed, and what of it can be
//! looked at directly - and what the run's activity says was read.

mod cloud_accounts;
mod surroundings;

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_ai::service::ProjectLlm;
use ou_ai::{
    execute_queued_ai_run, ClickHouseQueryClient, HttpClickHouseQueryClient, PgAiRunLimitsReader,
    QueuedRunServices, AI_ALERT_INVESTIGATION_FEATURE, AI_INCIDENT_INVESTIGATION_FEATURE,
};
use ou_model_hooks::service_hours::testing::{stored, OFFICE};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::investigation_engine::{Reply, ScriptedProjectLlm};
use crate::shared_reads::{install, WithStore};

type Failure = Box<dyn std::error::Error>;
type TestResult = Result<(), Failure>;

/// Inserts `row`, each column by its name, and answers its id.
async fn insert(pool: &PgPool, table: &str, mut row: Value) -> Result<Uuid, Failure> {
    row["version"] = json!(1);
    row["_id"] = json!(Uuid::new_v4());
    fill(pool, table, &row).await?;
    Ok(serde_json::from_value(row["_id"].take())?)
}

async fn fill(pool: &PgPool, table: &str, row: &Value) -> Result<(), Failure> {
    let columns: Vec<String> = row
        .as_object()
        .into_iter()
        .flat_map(|row| row.keys())
        .map(|column| format!("\"{column}\""))
        .collect();
    let columns = columns.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({columns}) SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(row)
        .execute(pool)
        .await?;
    Ok(())
}

/// `row` with the columns of `more`.
fn with(mut row: Value, more: Value) -> Value {
    if let (Value::Object(row), Value::Object(more)) = (&mut row, more) {
        row.extend(more);
    }
    row
}

/// A shop with a checkout that a monitor watches.
struct Shop {
    pool: PgPool,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    project: Uuid,
    monitor: Uuid,
    service: Uuid,
    label: Uuid,
    /// The states a record starts and ends in, and a severity: the incidents', the alerts'.
    incident_states: [Uuid; 2],
    alert_states: [Uuid; 2],
    severities: [Uuid; 2],
}

impl Shop {
    async fn open(
        pool: PgPool,
        clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    ) -> Result<Self, Failure> {
        let name = format!("shop-{}", Uuid::new_v4().simple());
        let project = json!({ "name": "Shop", "slug": name, "enableAi": true });
        let project = insert(&pool, "Project", project).await?;
        let named =
            |name: &str| json!({ "projectId": project, "name": name, "slug": name.to_lowercase() });
        let mut incident_states = Vec::new();
        let mut alert_states = Vec::new();
        for (name, order) in [("Investigating", 1), ("Resolved", 2)] {
            let is_open = order == 1;
            let state = json!({
                "projectId": project, "name": name, "color": "#ef4444", "order": order,
                "isCreatedState": is_open, "isResolvedState": !is_open,
            });
            alert_states.push(insert(&pool, "AlertState", state.clone()).await?);
            let state = with(state, json!({ "slug": name.to_lowercase() }));
            incident_states.push(insert(&pool, "IncidentState", state).await?);
        }
        let severity = with(named("Critical"), json!({ "color": "#ef4444", "order": 1 }));
        let severities = [
            insert(&pool, "IncidentSeverity", severity.clone()).await?,
            insert(&pool, "AlertSeverity", severity).await?,
        ];
        let status = json!({ "color": "#22c55e", "priority": 1, "isOperationalState": true });
        let status = insert(&pool, "MonitorStatus", with(named("Up"), status)).await?;
        let monitor = json!({ "monitorType": "API", "currentMonitorStatusId": status });
        let monitor = insert(&pool, "Monitor", with(named("Checkout API"), monitor)).await?;
        let service = insert(&pool, "Service", named("checkout")).await?;
        let label = with(named("payments"), json!({ "color": "#000000" }));
        let label = insert(&pool, "Label", label).await?;
        Ok(Self {
            pool,
            clickhouse,
            project,
            monitor,
            service,
            label,
            incident_states: [incident_states[0], incident_states[1]],
            alert_states: [alert_states[0], alert_states[1]],
            severities,
        })
    }

    /// An incident of the checkout's monitor, service and label.
    async fn incident(
        &self,
        number: i64,
        title: &str,
        is_resolved: bool,
        more: Value,
    ) -> Result<Uuid, Failure> {
        let incident = json!({
            "projectId": self.project, "title": title, "slug": format!("incident-{number}"),
            "incidentNumber": number, "incidentSeverityId": self.severities[0],
            "currentIncidentStateId": self.incident_states[usize::from(is_resolved)],
        });
        let incident = insert(&self.pool, "Incident", with(incident, more)).await?;
        for (table, column, id) in [
            ("IncidentMonitor", "monitorId", self.monitor),
            ("IncidentService", "serviceId", self.service),
            ("IncidentLabel", "labelId", self.label),
        ] {
            self.link(table, ("incidentId", incident), (column, id))
                .await?;
        }
        Ok(incident)
    }

    /// An alert of the checkout's monitor.
    async fn alert(
        &self,
        number: i64,
        title: &str,
        is_resolved: bool,
        more: Value,
    ) -> Result<Uuid, Failure> {
        let alert = json!({
            "projectId": self.project, "title": title, "alertNumber": number,
            "alertSeverityId": self.severities[1], "monitorId": self.monitor,
            "currentAlertStateId": self.alert_states[usize::from(is_resolved)],
        });
        insert(&self.pool, "Alert", with(alert, more)).await
    }

    async fn link(&self, table: &str, a: (&str, Uuid), b: (&str, Uuid)) -> Result<(), Failure> {
        let mut row = json!({});
        row[a.0] = json!(a.1);
        row[b.0] = json!(b.1);
        fill(&self.pool, table, &row).await
    }

    /// Investigates the record that `column` of a run names, to its end.
    async fn investigate(
        &self,
        column: &str,
        id: Uuid,
        llm: &Arc<ScriptedProjectLlm>,
    ) -> Result<Uuid, Failure> {
        let mut run = json!({
            "projectId": self.project, "runType": "Investigation", "status": "Running",
            "startedAt": Utc::now(),
        });
        run[column] = json!(id);
        let run = insert(&self.pool, "AIRun", run).await?;
        let services = QueuedRunServices {
            pool: self.pool.clone(),
            clickhouse: self.clickhouse.clone(),
            project_llm: Arc::clone(llm) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(PgAiRunLimitsReader::new(self.pool.clone())),
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        };
        execute_queued_ai_run(&services, Some(run), None, Some(self.project)).await?;
        Ok(run)
    }

    /// What the run's activity recorded, by the kind of its steps.
    async fn activity(&self, run: Uuid, event_type: &str) -> Result<Vec<Value>, Failure> {
        let events: Vec<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "resultSummary" FROM "AIRunEvent"
                WHERE "aiRunId" = $1 AND "eventType" = $2 ORDER BY "sequence""#,
        )
        .bind(run)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await?;
        Ok(events.into_iter().flatten().collect())
    }
}

/// The first request of a feature: what the run's instructions say, and its question.
fn first_request(llm: &ScriptedProjectLlm, feature: &str) -> Result<(String, String), Failure> {
    let calls = llm.calls_of(feature);
    let first = calls.first().ok_or("the model was not asked")?;
    let [system, question, ..] = first.messages.as_slice() else {
        return Err("the first request has no question".into());
    };
    Ok((system.content.clone(), question.content.clone()))
}

/// The section of `text` under `heading`, to the next heading of its kind.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let Some((_, section)) = text.split_once(&format!("\n{heading}\n")) else {
        return "";
    };
    section.split("\n\n#").next().unwrap_or_default()
}

fn assert_says(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "no {part:?} in:\n{text}");
    }
}

fn ndjson(rows: &[Value]) -> String {
    let lines: Vec<String> = rows.iter().map(Value::to_string).collect();
    lines.join("\n") + "\n"
}

/// A deploy of the checkout, and its requests on either side of it: after it one in five fails.
fn deploy_that_broke_the_checkout(shop: &Shop, at: DateTime<Utc>) -> (Value, Vec<Value>) {
    let time = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
    let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or_default();
    let of_checkout = json!({
        "projectId": shop.project, "primaryEntityId": shop.service,
        "primaryEntityType": "OpenTelemetry", "retentionDate": "2099-01-01 00:00:00",
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    let deploy = json!({
        "_id": Uuid::new_v4(), "time": time(at), "eventType": "deployment",
        "title": "Deploy checkout v2.4.1",
        "attributes": {
            "service.version": "v2.4.1", "oneuptime.change.previous_version": "v2.4.0",
            "oneuptime.change.source": "github",
        },
    });
    let mut spans = Vec::new();
    for index in 0..600_i64 {
        for (since, is_after) in [(-29, false), (1, true)] {
            let start = at + Duration::minutes(since) + Duration::seconds(index * 2);
            let end = start + Duration::milliseconds(50);
            let span = json!({
                "_id": Uuid::new_v4(), "traceId": Uuid::new_v4().simple().to_string(),
                "spanId": format!("{since}-{index}"), "name": "POST /checkout",
                "kind": "SPAN_KIND_SERVER", "startTime": time(start), "endTime": time(end),
                "startTimeUnixNano": nanos(start), "endTimeUnixNano": nanos(end),
                "durationUnixNano": 50_000_000,
                "statusCode": if is_after && index % 5 == 0 { 2 } else { 1 },
                "statusMessage": "", "events": "[]", "attributes": {}, "entityKeys": [],
                "hasException": false, "isRootSpan": true,
            });
            spans.push(with(span, of_checkout.clone()));
        }
    }
    (with(deploy, of_checkout), spans)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_incident_starts_with_the_past_one_like_it_and_what_is_known_around_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [
        "ChangeEventV1",
        "SpanItemV3",
        "ExceptionItemV3",
        "LogItemV3",
    ];
    let (telemetry, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&tables).await?);
    let server = telemetry.server();
    let reads = HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        telemetry.database(),
    )?;
    let shop = Shop::open(pool.clone(), Some(Arc::new(reads))).await?;
    let now = Utc::now();
    let ago = |minutes: i64| now - Duration::minutes(minutes);

    // The same happened before, twice; one of them only some of the project may see.
    let past = shop
        .incident(
            41,
            "Checkout returns errors",
            true,
            json!({
                "createdAt": ago(4_000),
                "rootCause": "The connection pool ran out after a deploy.",
            }),
        )
        .await?;
    let fix = json!({
        "projectId": shop.project, "incidentId": past, "status": "Executed",
        "executionMode": "Suggest", "suggestionType": "Runbook",
        "runbookNameSnapshot": "Restart checkout", "verificationStatus": "Verified",
    });
    insert(&pool, "AutoRemediationSuggestion", fix).await?;
    shop.incident(
        42,
        "Payroll was readable at the checkout",
        true,
        json!({ "createdAt": ago(3_000), "rootCause": "A leak.", "isPrivate": true }),
    )
    .await?;

    // The one it is about: ten minutes old, on a host and in a cluster, declared by a case.
    let about =
        json!({ "createdAt": ago(10), "description": "Too many connections since a deploy" });
    let incident = shop.incident(43, "Checkout is down", false, about).await?;
    let on = |name: &str, identifier: &str| {
        with(
            json!({ "projectId": shop.project, "name": name, "slug": name }),
            json!({ identifier: name }),
        )
    };
    let host = insert(&pool, "Host", on("web-1", "hostIdentifier")).await?;
    let cluster = on("prod", "clusterIdentifier");
    let cluster = insert(&pool, "KubernetesCluster", cluster).await?;
    let to_incident = ("incidentId", incident);
    shop.link("IncidentHost", to_incident, ("hostId", host))
        .await?;
    let to_cluster = ("kubernetesClusterId", cluster);
    shop.link("IncidentKubernetesCluster", to_incident, to_cluster)
        .await?;
    for (number, title, is_private) in [(7, "CPU is high", false), (8, "Root was signed in", true)]
    {
        let alert = json!({
            "createdAt": ago(15), "isPrivate": is_private, "rootCause": "A runaway job.",
            "monitorId": null,
        });
        let alert = shop.alert(number, title, false, alert).await?;
        shop.link("AlertHost", ("alertId", alert), ("hostId", host))
            .await?;
    }
    let slo = json!({
        "projectId": shop.project, "name": "Checkout availability", "slug": "checkout",
        "targetPercentage": 99.9, "currentSliPercentage": 99.2, "currentBurnRate": 4.25,
        "errorBudgetRemainingPercentage": 12.5, "sloStatus": "At Risk",
        "lastEvaluatedAt": "2026-01-02T03:04:05.000Z",
    });
    let slo = insert(&pool, "ServiceLevelObjective", slo).await?;
    let counts = ("monitorId", shop.monitor);
    shop.link(
        "ServiceLevelObjectiveMonitor",
        ("serviceLevelObjectiveId", slo),
        counts,
    )
    .await?;
    // One that is measured while the shop is open.
    let hours = stored("Europe/Berlin", &OFFICE).map_err(|problem| problem.to_string())?;
    let store_hours = json!({
        "projectId": shop.project, "name": "Store hours", "slug": "store-hours",
        "targetPercentage": 99, "currentSliPercentage": 98.5, "currentBurnRate": 1.5,
        "errorBudgetRemainingPercentage": -50, "sloStatus": "Budget Exhausted",
        "lastEvaluatedAt": "2026-01-02T03:04:05.000Z",
        "serviceHours": hours, "serviceHoursTimezone": "Europe/Berlin",
    });
    let store_hours = insert(&pool, "ServiceLevelObjective", store_hours).await?;
    let to_store_hours = ("serviceLevelObjectiveId", store_hours);
    shop.link("ServiceLevelObjectiveMonitor", to_store_hours, counts)
        .await?;
    let level = json!({
        "projectId": shop.project, "name": "Open", "slug": "open", "color": "#ef4444", "order": 1,
    });
    let status = insert(&pool, "SecurityCaseStatus", level.clone()).await?;
    let priority = insert(&pool, "SecurityCasePriority", level).await?;
    let case = json!({
        "projectId": shop.project, "title": "Card testing", "caseNumberWithPrefix": "CASE-3",
        "securityCaseStatusId": status, "securityCasePriorityId": priority,
        "incidentId": incident, "detectionCount": 2,
        "entities": [{ "type": "IP Address", "value": "203.0.113.7" }],
    });
    insert(&pool, "SecurityCase", case).await?;
    let (deploy, spans) = deploy_that_broke_the_checkout(&shop, ago(22));
    for (table, rows) in [("ChangeEventV1", &vec![deploy]), ("SpanItemV3", &spans)] {
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(rows).as_bytes())
            .await?;
    }

    let llm = ScriptedProjectLlm::judging(&pool, vec![Reply::Report], "INCONCLUSIVE");
    let run = shop
        .investigate("triggeredByIncidentId", incident, &llm)
        .await?;
    let (system, question) = first_request(&llm, AI_INCIDENT_INVESTIGATION_FEATURE)?;

    let past = section(
        &question,
        "# Past resolved incidents in this project (recurrence context)",
    );
    assert_says(past, &[
        "\n- **#41 — Checkout returns errors**\n  Previously resolved. Root cause: The connection pool ran out after a deploy.\n  Monitors: Checkout API\n  Matched on: the same monitor (Checkout API); the same service (checkout); a shared label (payments); what happened reads alike (connection pool exhausted, deploy or release, checkout)",
        "\n  Fixed by OneUptime AI (verified): ran the runbook \"Restart checkout\"",
    ]);
    assert!(!question.contains("Payroll"), "{question}");
    assert_says(
        section(&question, "# Linked infrastructure"),
        &[
            &format!("- Host \"web-1\" (resourceType: Host, resourceId: {host})\n"),
            &format!("- Kubernetes cluster \"prod\" (resourceType: KubernetesCluster, resourceId: {cluster})\n"),
            &format!("- Service \"checkout\" (serviceId: {};", shop.service),
            "- Alert #7 \"CPU is high\" on Host \"web-1\": Critical, still open (Investigating), opened ",
            " (5 minutes before this incident). Root cause recorded: A runaway job.\n",
        ],
    );
    assert!(!question.contains("Root was signed in"), "{question}");
    assert_says(section(&question, "# Impact"), &[
        &format!(
            "- SLO \"Checkout availability\" (sloId: {slo}), counts monitor \"Checkout API\": At Risk - 99.2% against its 99.9% target over a rolling 30 days, 12.5% of its error budget left, burning its budget at 4.25x, measured 2026-01-02T03:04:05.000Z\n"
        ),
        &format!(
            "- SLO \"Store hours\" (sloId: {store_hours}), counts monitor \"Checkout API\": Budget Exhausted - 98.5% against its 99% target over the service hours (Europe/Berlin) of a rolling 30 days, "
        ),
    ]);
    assert_says(
        section(&question, "# Recent changes"),
        &[
            "- SUSPECT: ",
            " (12 minutes before this incident) - service \"checkout\": \"Deploy checkout v2.4.1\" (",
            "span error rate 0% → 20%",
        ],
    );
    assert_says(&question, &[
        "## The security case behind this incident\n",
        "\n- CASE-3 (securityCaseId \"",
        "\") \"Card testing\" - status \"Open\", priority \"Open\", 2 detection(s), about IP Address \"203.0.113.7\".",
        &format!("\n# Cluster access\n- Cluster \"prod\" (clusterId: {cluster}): NO kubectl access — "),
        &format!("\n# Infrastructure access\n- Host \"web-1\" (resourceId: {host}): NO direct access — No Host AI agent is connected; "),
        " Install the Host AI agent next to this host's telemetry collector: ",
    ]);
    assert_says(&system, &[
        "OneUptime AI CANNOT reach with kubectl: \"prod\".",
        "OneUptime AI CANNOT inspect directly: Host \"web-1\" (no Host AI agent is connected — the operator should install the Host AI agent (",
    ]);

    // Its activity says what was read, in words and in the numbers the page reads.
    let notes = shop.activity(run, "ProgressLog").await?;
    let [linked, changes] = notes.as_slice() else {
        return Err(format!("not two notes: {notes:?}").into());
    };
    assert_eq!(
        linked["message"],
        "Read 1 open or recent alert on host web-1, Kubernetes cluster prod and service checkout"
    );
    assert_eq!(linked["linkedInfrastructure"]["openAlertCount"], json!(1));
    assert_eq!(
        changes["message"],
        "Found 1 suspect among the recent changes"
    );
    assert_eq!(
        changes["recentChanges"],
        json!({
            "changeCount": 1, "suspectCount": 1, "checkedCount": 1, "hasMoreChanges": false,
            "lookbackMinutes": 120,
        })
    );
    // It could not tell the cause, and no log had arrived for it to read.
    let stalled = shop.activity(run, "InvestigationStalled").await?;
    assert_eq!(stalled.len(), 1, "{stalled:?}");
    assert_eq!(stalled[0]["logStall"]["reason"], json!("NoLogs"));
    assert_eq!(stalled[0]["logStall"]["logSearchCount"], json!(0));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_starts_with_the_past_alert_of_its_series_and_that_nothing_changed() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool.clone(), Some(Arc::new(NothingStored))).await?;
    let ago = |minutes: i64| Utc::now() - Duration::minutes(minutes);
    let series = |minutes: i64, more: Value| {
        let row = json!({ "createdAt": ago(minutes), "seriesFingerprint": "eu-west-1" });
        with(row, more)
    };
    let cause = "The queue was full.";
    shop.alert(
        11,
        "Latency is high",
        true,
        series(900, json!({ "rootCause": cause })),
    )
    .await?;
    // Nothing is known of what caused this one, and that one is private.
    shop.alert(12, "Latency is high again", true, series(800, json!({})))
        .await?;
    let private = json!({ "rootCause": "A leak.", "isPrivate": true });
    shop.alert(13, "Payroll is slow", true, series(700, private))
        .await?;
    let alert = shop
        .alert(14, "Latency is high", false, series(5, json!({})))
        .await?;

    let llm = ScriptedProjectLlm::judging(&pool, vec![Reply::Report], "NO_CODE_FIX");
    shop.investigate("triggeredByAlertId", alert, &llm).await?;
    let (_, question) = first_request(&llm, AI_ALERT_INVESTIGATION_FEATURE)?;
    let past = section(
        &question,
        "# Past resolved alerts in this project (recurrence context)",
    );
    assert_says(past, &[
        "\n- **Alert #11 — Latency is high**\n  Previously resolved. Root cause: The queue was full.\n  Monitor: Checkout API\n  The same monitor fired it for the same series as this alert.\n  Matched on: the same monitor and series; what happened reads alike (",
    ]);
    for unnamed in ["#12", "#13", "Payroll"] {
        assert!(
            !question.contains(unnamed),
            "{unnamed} is named: {question}"
        );
    }
    assert_says(
        section(&question, "# Recent changes"),
        &[
            "No change was recorded from ",
            "(120 minutes before this alert) to ",
        ],
    );
    assert_says(
        section(&question, "# Impact"),
        &["No SLO of this project counts this alert's monitors, and none is linked to it"],
    );
    assert!(!question.contains("# Linked infrastructure"), "{question}");
    Ok(())
}

/// An investigation that could not tell the cause says what stood in its way, as long as that was
/// its logs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_whose_log_searches_found_nothing_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, store) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3"]).await?);
    install();
    let telemetry = Arc::new(WithStore(LogsOfOthers, store));
    let shop = Shop::open(pool.clone(), Some(telemetry)).await?;
    for (number, verdict, is_told) in [(1, "INCONCLUSIVE", true), (2, "NO_CODE_FIX", false)] {
        let incident = shop
            .incident(number, "Checkout is down", false, json!({}))
            .await?;
        let search = Reply::Tool("search_logs", json!({}));
        let script = vec![search.clone(), search, Reply::Report];
        let llm = ScriptedProjectLlm::judging(&pool, script, verdict);
        let run = shop
            .investigate("triggeredByIncidentId", incident, &llm)
            .await?;
        let stalled = shop.activity(run, "InvestigationStalled").await?;
        assert_eq!(stalled.len(), usize::from(is_told), "{stalled:?}");
        for stall in stalled {
            assert_eq!(
                stall["message"],
                "OneUptime AI searched the logs 2 times and found nothing about this incident."
            );
            assert_eq!(stall["logStall"]["reason"], json!("NoMatchingLogs"));
            assert_eq!(stall["logStall"]["logSearchCount"], json!(2));
        }
    }
    Ok(())
}

/// Telemetry in which logs arrive, but none that a search finds.
#[derive(Debug)]
struct LogsOfOthers;

#[async_trait::async_trait]
impl ClickHouseQueryClient for LogsOfOthers {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        if sql.starts_with("SELECT 1 AS found FROM LogItemV3") {
            return Ok(vec![json!({ "found": 1 })]);
        }
        Ok(Vec::new())
    }
}

/// Telemetry that holds nothing.
#[derive(Debug)]
struct NothingStored;

#[async_trait::async_trait]
impl ClickHouseQueryClient for NothingStored {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_on_a_switch_starts_with_its_transceivers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool.clone(), None).await?;
    let optic = |index: i64, name: &str, health: &str| {
        json!({
            "interfaceIndex": index, "interfaceName": name, "health": health,
            "isPresent": health != "notDetected",
        })
    };
    let device = json!({
        "projectId": shop.project, "name": "core-1", "slug": "core-1", "hostname": "core-1.local",
        "transceiverSnapshot": [
            optic(1, "Gi1/0/1", "healthy"),
            optic(2, "Gi1/0/17", "healthy"),
            optic(3, "Gi1/0/2", "notDetected"),
        ],
    });
    let device = insert(&pool, "NetworkDevice", device).await?;
    let step = json!({
        "_type": "MonitorStep", "value": { "networkDeviceMonitor": { "networkDeviceId": device } },
    });
    let steps =
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [step] } });
    sqlx::query(
        r#"UPDATE "Monitor" SET "monitorType" = 'Network Device', "monitorSteps" = $2 WHERE "_id" = $1"#,
    )
    .bind(shop.monitor)
    .bind(steps)
    .execute(&pool)
    .await?;
    let alert = shop
        .alert(1, "Interface Gi1/0/17 is down", false, json!({}))
        .await?;

    let llm = ScriptedProjectLlm::judging(&pool, vec![Reply::Report], "NO_CODE_FIX");
    shop.investigate("triggeredByAlertId", alert, &llm).await?;
    let (_, question) = first_request(&llm, AI_ALERT_INVESTIGATION_FEATURE)?;
    let (_, optics) = question
        .split_once("### core-1\n")
        .ok_or("the device is not named")?;
    let lines: Vec<&str> = optics.lines().collect();
    assert_eq!(
        lines[0],
        "3 transceiver(s): 1 not detected, 0 past an alarm threshold, 0 past a warning threshold, 2 healthy."
    );
    // The port the alert is about first, then the one with a problem.
    for (line, port) in lines[1..].iter().zip(["Gi1/0/17", "Gi1/0/2", "Gi1/0/1"]) {
        assert!(line.contains(&format!("\"{port}\"")), "{line}");
    }
    // Without telemetry there is nothing to say of changes.
    assert!(!question.contains("# Recent changes"), "{question}");
    Ok(())
}
