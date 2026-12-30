//! What an incident or alert that a workflow opens does to the monitors of its project, with every
//! hook the app registers: linked to the router it names, it leaves the checks of a monitor
//! with the same name alone (#17600). What the workflow's next steps read of it. What an incident
//! takes from the template that its step picked (#18599). And who owns the record (#18662).

use std::collections::{BTreeMap, BTreeSet};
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
                record_trigger_chain: Vec::new(),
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

    /// Stores `row` in `table`.
    async fn store(&self, table: &str, row: Value) -> TestResult {
        let row = object(row);
        let columns: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
        let columns = columns.join(", ");
        let sql = format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(Value::Object(row))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// An incident template of the office that says `says` besides its title and severity.
    async fn template(&self, says: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut template = object(json!({
            "_id": id, "version": 1, "projectId": PROJECT, "slug": id, "templateName": "Outage",
            "templateDescription": "For an office without a network",
            "title": "The office is offline", "incidentSeverityId": SEVERITY
        }));
        template.extend(object(says));
        self.store("IncidentTemplate", template.into()).await?;
        Ok(id)
    }

    /// A team of `project`, and its only member.
    async fn on_call(&self, project: Uuid, email: &str) -> TestResult<(Uuid, Uuid)> {
        let [user, team] = [(); 2].map(|()| Uuid::new_v4());
        let person = json!({ "_id": user, "version": 1, "slug": user, "email": email });
        self.store("User", person).await?;
        let on_call = json!({
            "_id": team, "version": 1, "projectId": project, "name": "On call", "slug": team
        });
        self.store("Team", on_call).await?;
        let member = json!({
            "version": 1, "projectId": project, "teamId": team, "userId": user,
            "hasAcceptedInvitation": true
        });
        self.store("TeamMember", member).await?;
        Ok((user, team))
    }

    /// The incident that Create One Incident declares with these settings, as it is stored.
    async fn declare(&self, settings: Value) -> TestResult<Value> {
        let run = self.run_step("incident-create-one", settings, "").await?;
        let step = run.step_trace.iter().find(|step| step.node_id == "open");
        let id = step.ok_or("no step")?.return_values["model"]["_id"].clone();
        let sql = r#"SELECT to_jsonb(incident) FROM "Incident" AS incident WHERE _id::text = $1"#;
        let stored = sqlx::query_scalar(sql).bind(id.as_str());
        Ok(stored.fetch_one(&self.pool).await?)
    }

    /// What the only incident is linked to in `table`, by `column`.
    async fn links(&self, table: &str, column: &str) -> TestResult<BTreeSet<Uuid>> {
        let sql = format!(r#"SELECT "{column}" FROM "{table}""#);
        let linked: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        Ok(BTreeSet::from_iter(linked))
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

/// A step that picks a template and says nothing else declares what the template says: its text;
/// its custom fields, also with a value that its field no longer takes, but without a file that is
/// gone; its lists, to which the step's own resources are added; and its owners.
#[tokio::test]
async fn a_workflows_incident_takes_what_its_template_says() -> TestResult {
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    let (user, team) = office.on_call(PROJECT, "ada@example.com").await?;
    let [host, other_host] = [(); 2].map(|()| Uuid::new_v4());
    for (id, name) in [(host, "web-1"), (other_host, "web-2")] {
        let row = json!({
            "_id": id, "version": 1, "projectId": PROJECT, "name": name, "slug": name,
            "hostIdentifier": name
        });
        office.store("Host", row).await?;
    }
    for (name, kind) in [("Region", "Text"), ("Floor", "Number"), ("Runbook", "File")] {
        let row = json!({
            "version": 1, "projectId": PROJECT, "name": name, "customFieldType": kind
        });
        office.store("IncidentCustomField", row).await?;
    }
    let template = office
        .template(json!({
            "description": "Nobody can work",
            "customFields": {
                "Region": "eu", "Floor": "third", "Runbook": { "fileId": Uuid::new_v4() }
            }
        }))
        .await?;
    for (table, column, id) in [
        ("IncidentTemplateLabel", "labelId", LABEL),
        ("IncidentTemplateHost", "hostId", host),
    ] {
        let row = json!({ "incidentTemplateId": template, column: id });
        office.store(table, row).await?;
    }
    for (table, column, id) in [
        ("IncidentTemplateOwnerUser", "userId", user),
        ("IncidentTemplateOwnerTeam", "teamId", team),
    ] {
        let row = json!({
            "version": 1, "projectId": PROJECT, "incidentTemplateId": template, column: id
        });
        office.store(table, row).await?;
    }

    let settings = json!({ "incidentTemplateId": template, "affectedResources": "web-2" });
    let incident = office.declare(settings).await?;
    for (column, said) in [
        ("title", json!("The office is offline")),
        ("description", json!("Nobody can work")),
        ("incidentSeverityId", json!(SEVERITY)),
        ("customFields", json!({ "Region": "eu", "Floor": "third" })),
        ("isScopedToStatusPages", json!(false)),
        ("createdIncidentTemplateId", json!(template)),
    ] {
        assert_eq!(incident[column], said, "{column}");
    }
    for (table, column, ids) in [
        ("IncidentLabel", "labelId", BTreeSet::from([LABEL])),
        ("IncidentHost", "hostId", BTreeSet::from([host, other_host])),
        ("IncidentOwnerUser", "userId", BTreeSet::from([user])),
        ("IncidentOwnerTeam", "teamId", BTreeSet::from([team])),
    ] {
        assert_eq!(office.links(table, column).await?, ids, "{table}");
    }
    Ok(())
}

/// Whoever Owner Users and Owner Teams name owns the record, but for people who are not members of
/// the project and teams that are not its own: the run's log names each of those (#18662).
#[tokio::test]
async fn a_workflows_record_is_owned_by_those_named_who_are_in_the_project() -> TestResult {
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    let elsewhere = Uuid::new_v4();
    let project = json!({ "_id": elsewhere, "version": 1, "name": "Branch", "slug": "branch" });
    office.store("Project", project).await?;
    let (ada, ours) = office.on_call(PROJECT, "ada@example.com").await?;
    let (bob, theirs) = office.on_call(elsewhere, "bob@example.com").await?;

    for (table, people, left_out) in [
        (
            "Incident",
            json!([ada, bob, "nobody@example.com"]),
            format!("\"{bob}\", \"nobody@example.com\""),
        ),
        (
            "Alert",
            json!("Ada@example.com, bob@example.com"),
            "\"bob@example.com\"".to_string(),
        ),
    ] {
        let noun = table.to_lowercase();
        let severity = format!("{noun}SeverityId");
        let settings = json!({
            "json": { "title": "The office is offline", severity: SEVERITY },
            "ownerUsers": people, "ownerTeams": [theirs, ours]
        });
        let component = format!("{noun}-create-one");
        let log = office.run_step(&component, settings, "").await?.logs;
        for said in [
            format!("Owner Users: no member of this project has the ID or email address {left_out}: left out."),
            format!("Owner Teams: no team of this project has the ID \"{theirs}\": left out."),
        ] {
            assert!(log.contains(&said), "{table}: {log}");
        }
        for (owners, column, owner) in [("User", "userId", ada), ("Team", "teamId", ours)] {
            let owners = office
                .links(&format!("{table}Owner{owners}"), column)
                .await?;
            assert_eq!(owners, BTreeSet::from([owner]), "{table}");
        }
    }
    Ok(())
}

/// An incident of a template that is limited to status pages stays limited once all of those are
/// deleted: it is on no status page, and tells the subscribers of none.
#[tokio::test]
async fn a_workflows_incident_is_on_no_page_once_its_templates_pages_are_deleted() -> TestResult {
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    let page = Uuid::new_v4();
    let deleted = json!({
        "_id": page, "version": 1, "projectId": PROJECT, "name": "Customers", "slug": page,
        "deletedAt": "2026-12-24T00:00:00Z"
    });
    office.store("StatusPage", deleted).await?;
    let limited = json!({ "isScopedToStatusPages": true });
    let template = office.template(limited).await?;
    let listed = json!({ "incidentTemplateId": template, "statusPageId": page });
    office.store("IncidentTemplateStatusPage", listed).await?;

    let settings = json!({ "incidentTemplateId": template });
    let incident = office.declare(settings).await?;
    assert_eq!(incident["isScopedToStatusPages"], json!(true));
    let pages = office.links("IncidentStatusPage", "statusPageId").await?;
    assert_eq!(pages, BTreeSet::new());
    Ok(())
}

/// An incident of a template whose initial state was deleted starts in the created state.
#[tokio::test]
async fn a_workflows_incident_starts_as_created_once_its_templates_state_is_deleted() -> TestResult
{
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    let state = Uuid::new_v4();
    let deleted = json!({
        "_id": state, "version": 1, "projectId": PROJECT, "name": "Investigating",
        "slug": "investigating", "color": "#ffff00", "order": 9,
        "deletedAt": "2026-12-24T00:00:00Z"
    });
    office.store("IncidentState", deleted).await?;
    let starting = json!({ "initialIncidentStateId": state });
    let template = office.template(starting).await?;

    let settings = json!({ "incidentTemplateId": template });
    office.declare(settings).await?;
    let incident = office.record("Incident").await?;
    assert_eq!(
        incident["currentIncidentState"]["name"],
        json!("Identified")
    );
    Ok(())
}

/// What JSON Object sets wins over the template, also an empty text, nothing and an empty list.
#[tokio::test]
async fn what_a_workflows_step_sets_wins_over_the_template_even_when_it_is_empty() -> TestResult {
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    let status = Uuid::new_v4();
    let offline = json!({
        "_id": status, "version": 1, "projectId": PROJECT, "name": "Offline", "slug": "offline",
        "color": "#ff0000", "priority": 2
    });
    office.store("MonitorStatus", offline).await?;
    let template = office
        .template(json!({
            "description": "Nobody can work", "changeMonitorStatusToId": status,
            "customFields": { "Region": "eu", "Floor": "1" }
        }))
        .await?;
    let labelled = json!({ "incidentTemplateId": template, "labelId": LABEL });
    office.store("IncidentTemplateLabel", labelled).await?;

    let incident = json!({
        "title": "The lift is stuck", "description": "", "changeMonitorStatusToId": null,
        "labels": [], "customFields": { "Floor": "2" }
    });
    let settings = json!({ "incidentTemplateId": template, "json": incident });
    let incident = office.declare(settings).await?;
    for (column, said) in [
        ("title", json!("The lift is stuck")),
        ("description", json!("")),
        ("changeMonitorStatusToId", Value::Null),
        ("customFields", json!({ "Region": "eu", "Floor": "2" })),
        ("incidentSeverityId", json!(SEVERITY)),
    ] {
        assert_eq!(incident[column], said, "{column}");
    }
    let labels = office.links("IncidentLabel", "labelId").await?;
    assert_eq!(labels, BTreeSet::new());
    Ok(())
}

/// A template that is not the project's declares no incident, and the step says which it was.
#[tokio::test]
async fn a_workflow_declares_no_incident_from_another_projects_template() -> TestResult {
    let Some(office) = Office::start().await? else {
        return Ok(());
    };
    let elsewhere = Uuid::new_v4();
    let project = json!({ "_id": elsewhere, "version": 1, "name": "Branch", "slug": "branch" });
    office.store("Project", project).await?;
    let theirs = json!({ "projectId": elsewhere, "incidentSeverityId": null });
    let template = office.template(theirs).await?;

    let incident = object(json!({ "title": "The lift is stuck", "incidentSeverityId": SEVERITY }));
    let picked = object(json!({ "createdIncidentTemplateId": template }));
    let declared = office
        .records
        .create_one_with_misc("Incident", &office.run, incident, picked)
        .await;
    let refusal = declared.err().ok_or("the incident was declared")?;
    let expected = format!(
        "This incident references records that are not in this project: Incident Template \"{template}\"."
    );
    assert!(refusal.to_string().contains(&expected), "{refusal}");
    assert_eq!(office.linked("Incident").await?, (0, 0, 0));
    Ok(())
}
