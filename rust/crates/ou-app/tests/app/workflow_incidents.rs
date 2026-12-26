//! What an incident or alert that a workflow opens does to the monitors of its project, with every
//! hook the app registers: linked to the router it names, it leaves the checks of a monitor
//! with the same name alone (#17600). And what the workflow's next steps read of it.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Utc;
use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_monitor::probe_store::oldest_waiting_check_due_at;
use ou_workflow::components::BaseModelStore;
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, LiveIntegrationBackend,
    PgBaseModelStore, RunPrincipal, WorkflowDefinition, WorkflowEdge, WorkflowEngine,
    WorkflowGraph, WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowStatus,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Services, TestResult, LIMIT};

const PROJECT: Uuid = Uuid::from_u128(0x7d1e_2f30_0000_4000_8000_0000_0000_0001);
const SEVERITY: Uuid = Uuid::from_u128(0x7d1e_2f30_0000_4000_8000_0000_0000_0002);
const RESOLVED: Uuid = Uuid::from_u128(0x7d1e_2f30_0000_4000_8000_0000_0000_0003);
const PROBE: Uuid = Uuid::from_u128(0x7d1e_2f30_0000_4000_8000_0000_0000_0004);
const MONITOR: Uuid = Uuid::from_u128(0x7d1e_2f30_0000_4000_8000_0000_0000_0005);
const ROUTER: Uuid = Uuid::from_u128(0x7d1e_2f30_0000_4000_8000_0000_0000_0006);
const LABEL: Uuid = Uuid::from_u128(0x7d1e_2f30_0000_4000_8000_0000_0000_0007);

/// An office whose router and the monitor that pings it have one name.
struct Office {
    _services: Services,
    pool: PgPool,
    records: Arc<PgBaseModelStore>,
    run: RunPrincipal,
}

impl Office {
    async fn start() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let env = services.env(&[]);
        let datastores = Datastores::connect(&env, LIMIT).await?;
        let pool = datastores.postgres.clone();
        ou_app::workers::ensure_queue(&pool).await?;
        let status = Uuid::new_v4();
        let mut statements = vec![
            format!(
                r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Office', 'office')"#
            ),
            format!(
                r##"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Major', 'major', '#ff0000', 1)"##
            ),
            format!(
                r##"INSERT INTO "AlertSeverity" (_id, version, "projectId", name, slug, color, "order") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Major', 'major', '#ff0000', 1)"##
            ),
            format!(
                r##"INSERT INTO "Label" (_id, version, "projectId", name, slug, color) VALUES ('{LABEL}', 1, '{PROJECT}', 'Network', 'network', '#0000ff')"##
            ),
            format!(
                r##"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority, "isOperationalState") VALUES ('{status}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1, true)"##
            ),
            format!(
                r#"INSERT INTO "Probe" (_id, version, key, name, slug, "probeVersion") VALUES ('{PROBE}', 1, 'probe-key', 'Office', 'office', '18.8.0')"#
            ),
            format!(
                r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId") VALUES ('{MONITOR}', 1, '{PROJECT}', 'WAN-RTR-01', 'wan-rtr-01', 'Ping', '{status}')"#
            ),
            format!(
                r#"INSERT INTO "MonitorProbe" (version, "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt") VALUES (1, '{PROJECT}', '{PROBE}', '{MONITOR}', true, now() - interval '1 minute')"#
            ),
            format!(
                r#"INSERT INTO "NetworkDevice" (_id, version, "projectId", name, slug, hostname) VALUES ('{ROUTER}', 1, '{PROJECT}', 'WAN-RTR-01', 'wan-rtr-01', '192.0.2.1')"#
            ),
        ];
        for (order, (state, name, flag)) in [
            (Uuid::new_v4(), "Identified", "isCreatedState"),
            (Uuid::new_v4(), "Acknowledged", "isAcknowledgedState"),
            (RESOLVED, "Resolved", "isResolvedState"),
        ]
        .into_iter()
        .enumerate()
        {
            statements.push(format!(
                r##"INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "order", "{flag}") VALUES ('{state}', 1, '{PROJECT}', '{name}', '{state}', '#00ff00', {order}, true)"##
            ));
            statements.push(format!(
                r##"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "{flag}") VALUES (1, '{PROJECT}', '{name}', '#00ff00', {order}, true)"##
            ));
        }
        for statement in statements {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await?;
        }
        let service = AppDatabase::new(&env, &datastores)?.service();
        Ok(Some(Self {
            _services: services,
            records: Arc::new(PgBaseModelStore::new(pool.clone(), service)),
            pool,
            run: RunPrincipal {
                project_id: PROJECT.to_string(),
                workflow_id: Uuid::new_v4().to_string(),
                ..RunPrincipal::default()
            },
        }))
    }

    /// Runs a workflow of one step, and one that writes `said` to the run's log after it.
    async fn run_step(
        &self,
        component: &str,
        arguments: Value,
        said: &str,
    ) -> TestResult<WorkflowLogRecord> {
        let node = |id: &str, component: &str, arguments: Value| WorkflowNode {
            id: id.to_string(),
            component_id: component.to_string(),
            is_trigger: component == "manual",
            arguments: object(arguments),
            title: None,
        };
        let edge = |from: &str, port: &str, to: &str| WorkflowEdge {
            source_node_id: from.to_string(),
            source_port_id: port.to_string(),
            target_node_id: to.to_string(),
        };
        let done = ["success", "opened", "updated", "unchanged"];
        let workflows = Arc::new(InMemoryWorkflowStore::default());
        workflows.upsert_workflow(WorkflowDefinition {
            id: self.run.workflow_id.clone(),
            project_id: self.run.project_id.clone(),
            name: "Open what another tool reports".to_string(),
            is_enabled: true,
            is_archived: false,
            trigger_id: Some("manual".to_string()),
            trigger_arguments: Map::new(),
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as: WorkflowRunAs::Default,
            graph: WorkflowGraph {
                nodes: vec![
                    node("start", "manual", json!({})),
                    node("open", component, arguments),
                    node("say", "log", json!({ "value": said })),
                ],
                edges: [edge("start", "success", "open")]
                    .into_iter()
                    .chain(done.map(|port| edge("open", port, "say")))
                    .collect(),
            },
        });
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        let mut engine = WorkflowEngine::in_memory(workflows as _, queue as _);
        engine.model_store = Arc::clone(&self.records) as _;
        engine.integration_backend = Arc::new(LiveIntegrationBackend::new());
        let run = engine
            .execute(ExecuteWorkflowRequest {
                workflow_id: self.run.workflow_id.clone(),
                workflow_log_id: None,
                data: json!({}).into(),
                is_test_run: false,
                is_dry_run: false,
                call_chain: Vec::new(),
                run_only_component_id: None,
                pinned_step_outputs: BTreeMap::new(),
                resume_state: None,
                started_by_user_id: None,
                caller_run_as: None,
                timeout_ms: None,
                fail_on_unresolved_references: false,
            })
            .await?;
        assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
        Ok(run)
    }

    /// The only record of `table`, as a step hands it on: read from the database.
    async fn record(&self, table: &str) -> TestResult<Value> {
        let noun = table.to_lowercase();
        let sql = format!(
            r#"SELECT jsonb_build_object(
                 '_id', record._id, 'title', record.title,
                 '{noun}Number', record."{noun}Number",
                 '{noun}NumberWithPrefix', record."{noun}NumberWithPrefix",
                 '{noun}Severity', jsonb_build_object('_id', severity._id, 'name', severity.name),
                 'current{table}State', jsonb_build_object(
                   '_id', state._id, 'name', state.name, 'order', state."order",
                   'isAcknowledgedState', state."isAcknowledgedState",
                   'isResolvedState', state."isResolvedState"))
               FROM "{table}" AS record
               JOIN "{table}Severity" AS severity ON severity._id = record."{noun}SeverityId"
               JOIN "{table}State" AS state ON state._id = record."current{table}StateId""#
        );
        let mut found: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        assert_eq!(found.len(), 1, "{table}");
        Ok(found.pop().unwrap_or_default())
    }

    /// How many records of `table` there are, how many of them are linked to the router, and
    /// how many to the monitor.
    async fn linked(&self, table: &str) -> TestResult<(i64, i64, i64)> {
        let monitors = match table {
            "Alert" => format!(r#"SELECT COUNT(*) FROM "Alert" WHERE "monitorId" = '{MONITOR}'"#),
            _ => {
                format!(r#"SELECT COUNT(*) FROM "{table}Monitor" WHERE "monitorId" = '{MONITOR}'"#)
            }
        };
        let counts = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT (SELECT COUNT(*) FROM "{table}"),
                 (SELECT COUNT(*) FROM "{table}NetworkDevice" WHERE "networkDeviceId" = '{ROUTER}'),
                 ({monitors})"#
        )));
        Ok(counts.fetch_one(&self.pool).await?)
    }

    /// Whether the probe is handed the monitor when it next asks for work.
    async fn is_monitor_checked(&self) -> TestResult<bool> {
        let waiting = oldest_waiting_check_due_at(&self.pool, &[PROBE], Utc::now()).await?;
        Ok(waiting.get(&PROBE).is_some_and(Option::is_some))
    }
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Each of the four steps with the setting links the router, and the probe goes on checking the
/// monitor of its name.
#[tokio::test]
async fn an_incident_a_workflow_opens_about_a_router_stops_no_checks() -> TestResult {
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    assert!(office.is_monitor_checked().await?);
    let from_another_tool = |outside_id: &str| {
        json!({
            "what-happened": "open", "outside-id": outside_id, "title": "WAN-RTR-01 is down",
            "affectedResources": "wan-rtr-01"
        })
    };
    let incident = json!({
        "json": { "title": "WAN-RTR-01 is down", "incidentSeverityId": SEVERITY },
        "affectedResources": "WAN-RTR-01"
    });
    let alert = json!({
        "json": { "title": "WAN-RTR-01 is down", "alertSeverityId": SEVERITY },
        "affectedResources": "192.0.2.1"
    });
    for (component, arguments, table, opened) in [
        ("incident-create-one", incident, "Incident", 1),
        (
            "incident-from-another-tool",
            from_another_tool("a-1"),
            "Incident",
            2,
        ),
        ("alert-create-one", alert, "Alert", 1),
        (
            "alert-from-another-tool",
            from_another_tool("a-2"),
            "Alert",
            2,
        ),
    ] {
        let log = office.run_step(component, arguments, "").await?.logs;
        assert!(
            log.contains("Affected Resources: linked network device WAN-RTR-01."),
            "{component}: {log}"
        );
        assert_eq!(
            office.linked(table).await?,
            (opened, opened, 0),
            "{component}: records, linked to the router, linked to the monitor"
        );
        assert!(office.is_monitor_checked().await?, "{component}");
    }
    Ok(())
}

/// A monitor an incident is linked to, on purpose or by the name it was found by before, is not
/// checked while the incident is open, and is again once it is resolved.
#[tokio::test]
async fn a_monitor_a_workflows_incident_paused_is_checked_again_once_it_is_resolved() -> TestResult
{
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    let incident = json!({
        "title": "WAN-RTR-01 is down", "incidentSeverityId": SEVERITY,
        "monitors": [{ "_id": MONITOR }]
    });
    let incident = office
        .records
        .create_one("Incident", &office.run, object(incident))
        .await?;
    assert_eq!(office.linked("Incident").await?, (1, 0, 1));
    assert!(!office.is_monitor_checked().await?);

    let resolved = json!({ "incidentId": incident["_id"], "incidentStateId": RESOLVED });
    office
        .records
        .create_one("IncidentStateTimeline", &office.run, object(resolved))
        .await?;
    assert!(office.is_monitor_checked().await?);
    Ok(())
}

/// The next steps read the state and the severity the record has now, whether the step opened it,
/// moved it or left it as it was. They get its ID, its number and its title besides, and nothing
/// else; and a label that is no ID is left out, not made.
#[tokio::test]
async fn the_next_steps_read_the_state_and_severity_of_what_another_tool_reports() -> TestResult {
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    for table in ["Incident", "Alert"] {
        let noun = table.to_lowercase();
        let read =
            |field: &str| format!("{{{{local.components.open.returnValues.record.{field}}}}}");
        let said = format!(
            "{} is {} at {}, over: {}",
            read(&format!("{noun}NumberWithPrefix")),
            read(&format!("current{table}State.name")),
            read(&format!("{noun}Severity.name")),
            read(&format!("current{table}State.isResolvedState")),
        );
        for (what_happened, port, state, is_over) in [
            ("open", "opened", "Identified", false),
            ("open", "unchanged", "Identified", false),
            ("acknowledge", "updated", "Acknowledged", false),
            ("acknowledge", "unchanged", "Acknowledged", false),
            ("resolve", "updated", "Resolved", true),
            ("resolve", "unchanged", "Resolved", true),
        ] {
            let about = format!("{table}: {what_happened} is {port}");
            let arguments = json!({
                "what-happened": what_happened, "outside-id": 40312, "title": "WAN-RTR-01 is down",
                "labels": format!("{LABEL}, wan")
            });
            let component = format!("{noun}-from-another-tool");
            let run = office.run_step(&component, arguments, &said).await?;

            let step = run.step_trace.iter().find(|step| step.node_id == "open");
            let returned: Value = step.ok_or("no step")?.return_values.clone().into();
            let record = office.record(table).await?;
            assert_eq!(returned["record"], record, "{about}");
            let number = record[format!("{noun}NumberWithPrefix")]
                .as_str()
                .unwrap_or_default();
            let expected = format!("{number} is {state} at Major, over: {is_over}");
            assert!(run.logs.contains(&expected), "{about}: {}", run.logs);
            assert_eq!(
                run.logs
                    .contains("Labels: 1 entry is not a label's ID and was left out."),
                port == "opened",
                "{about}: {}",
                run.logs
            );
        }
        let labels = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT (SELECT COUNT(*) FROM "Label"), (SELECT COUNT(*) FROM "{table}Label" WHERE "labelId" = '{LABEL}')"#
        )));
        let labels: (i64, i64) = labels.fetch_one(&office.pool).await?;
        assert_eq!(labels, (1, 1), "{table}: labels, records with it");
    }
    Ok(())
}
