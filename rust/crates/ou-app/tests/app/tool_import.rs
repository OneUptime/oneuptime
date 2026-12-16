//! Moving over from PagerDuty and Opsgenie (#14473): a recorded export of
//! each tool is answered by a local server standing in for the tool's API,
//! and the real importer reads it, plans it and makes what was ticked in a
//! fresh database, through the records' own creates and hooks, as the
//! project's owner. The tests check what was made - people invited, teams
//! with their members, schedules with their layers and the people on them,
//! policies with their escalation rules and whom each pages, services with
//! their owners - and what each run said of it.

use crate::support::{composition, Services, TestResult};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_app::workers;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, RbacEngine};
use ou_domain_platform::tool_import::http::{LocalTransport, RealPacer};
use ou_domain_platform::tool_import::runs::{self, ExecuteDeps, ExecuteOutcome, RunSettings};
use ou_domain_platform::tool_import::worker::run_settings;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type Answer = (u16, Value);
type Fixture = fn(&str, &HashMap<String, String>) -> Answer;

#[derive(Clone)]
struct FakeTool {
    authorization: &'static str,
    fixture: Fixture,
    seen: Arc<Mutex<Vec<String>>>,
}

async fn answer(State(tool): State<FakeTool>, uri: Uri, headers: HeaderMap) -> Response {
    let query: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    if let Ok(mut seen) = tool.seen.lock() {
        seen.push(uri.to_string());
    }
    let given = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let (status, body) = if given == tool.authorization {
        (tool.fixture)(uri.path(), &query)
    } else {
        (401, json!({ "error": { "message": "Invalid API key" } }))
    };
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

/// Serves `fixture` on a local port, as the tool's API at `host`.
async fn serve(
    host: &str,
    authorization: &'static str,
    fixture: Fixture,
) -> TestResult<(LocalTransport, Arc<Mutex<Vec<String>>>)> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let tool = FakeTool {
        authorization,
        fixture,
        seen: Arc::clone(&seen),
    };
    let router = Router::new().fallback(answer).with_state(tool);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let mut targets = HashMap::new();
    targets.insert(host.to_string(), format!("http://{address}"));
    Ok((LocalTransport::new(targets), seen))
}

fn offset_of(query: &HashMap<String, String>) -> usize {
    query
        .get("offset")
        .and_then(|offset| offset.parse().ok())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// PagerDuty's REST API v2, as an account with three people, a team, a
// schedule, a policy and two services answers it.
// ---------------------------------------------------------------------------

fn pagerduty(path: &str, query: &HashMap<String, String>) -> Answer {
    match path {
        // Two pages: the first says there is more.
        "/users" if offset_of(query) == 0 => (
            200,
            json!({
                "users": [
                    { "id": "PU1", "name": "Ann Archer", "email": "Ann@Example.com",
                      "html_url": "https://acme.pagerduty.com/users/PU1", "teams": [{ "id": "PT1" }] },
                    { "id": "PU2", "name": "Bob Baker", "email": "bob@example.com", "teams": [{ "id": "PT1" }] }
                ],
                "limit": 2, "offset": 0, "more": true
            }),
        ),
        "/users" => (
            200,
            json!({
                "users": [{ "id": "PU3", "name": "Cy Cole", "email": "cy@example.com", "teams": [] }],
                "limit": 2, "offset": 2, "more": false
            }),
        ),
        "/teams" => (
            200,
            json!({ "teams": [{ "id": "PT1", "name": "Platform", "description": "Keeps the lights on" }], "more": false }),
        ),
        "/schedules" => (
            200,
            json!({
                "schedules": [{
                    "id": "PS1", "name": "Primary", "time_zone": "Europe/Berlin",
                    "teams": [{ "id": "PT1" }],
                    "schedule_layers": [{
                        "id": "PL1", "name": "Weekly",
                        "start": "2026-01-05T09:00:00+01:00",
                        "rotation_virtual_start": "2026-01-05T09:00:00+01:00",
                        "rotation_turn_length_seconds": 604800,
                        "users": [{ "user": { "id": "PU1" } }, { "user": { "id": "PU2" } }],
                        "restrictions": []
                    }]
                }],
                "more": false
            }),
        ),
        "/v3/schedules" => (404, json!({ "error": { "message": "Not Found" } })),
        "/escalation_policies" => (
            200,
            json!({
                "escalation_policies": [{
                    "id": "PP1", "name": "Default", "num_loops": 2, "teams": [{ "id": "PT1" }],
                    "escalation_rules": [
                        { "escalation_delay_in_minutes": 10, "targets": [
                            { "type": "user_reference", "id": "PU1" },
                            { "type": "schedule_reference", "id": "PS1" }
                        ] },
                        { "escalation_delay_in_minutes": 15, "targets": [
                            { "type": "user_reference", "id": "PU3" }
                        ] }
                    ]
                }],
                "more": false
            }),
        ),
        "/services" => (
            200,
            json!({
                "services": [
                    { "id": "PV1", "name": "Checkout API", "description": "Takes the money", "status": "active", "teams": [{ "id": "PT1" }] },
                    { "id": "PV2", "name": "Legacy", "status": "disabled", "teams": [] }
                ],
                "more": false
            }),
        ),
        _ => (404, json!({ "error": { "message": "Not Found" } })),
    }
}

/// The same account, whose key may not read services.
fn pagerduty_without_services(path: &str, query: &HashMap<String, String>) -> Answer {
    if path == "/services" {
        return (403, json!({ "error": { "message": "Access Denied" } }));
    }
    pagerduty(path, query)
}

// ---------------------------------------------------------------------------
// Opsgenie, as an account with 101 people (two pages of 100), a team whose
// members the list leaves out, a schedule, an escalation and a service.
// ---------------------------------------------------------------------------

fn opsgenie_user(index: usize) -> Value {
    json!({ "id": format!("OU{index}"), "username": format!("person{index}@example.com"), "fullName": format!("Person {index}") })
}

fn opsgenie(path: &str, query: &HashMap<String, String>) -> Answer {
    match path {
        "/v2/account" => (200, json!({ "data": { "name": "acme-ops" } })),
        "/v2/users" => {
            let offset = offset_of(query);
            let users: Vec<Value> = (offset..101.min(offset + 100)).map(opsgenie_user).collect();
            (200, json!({ "data": users, "totalCount": 101 }))
        }
        "/v2/teams" => (
            200,
            json!({ "data": [{ "id": "OT1", "name": "SRE", "description": "Site reliability" }] }),
        ),
        "/v2/teams/OT1" => (
            200,
            json!({ "data": { "id": "OT1", "members": [
                { "user": { "id": "OU1", "username": "person1@example.com" } },
                { "user": { "id": "OU100", "username": "person100@example.com" } }
            ] } }),
        ),
        "/v2/schedules" => (
            200,
            json!({ "data": [{
                "id": "OS1", "name": "SRE On-Call", "timezone": "America/New_York", "enabled": true,
                "ownerTeam": { "id": "OT1" },
                "rotations": [{
                    "id": "OR1", "name": "Daily", "startDate": "2026-01-01T13:00:00Z", "type": "daily", "length": 1,
                    "participants": [{ "type": "user", "id": "OU1" }, { "type": "user", "id": "OU2" }],
                    "timeRestriction": { "type": "time-of-day",
                        "restriction": { "startHour": 9, "startMin": 0, "endHour": 17, "endMin": 0 } }
                }]
            }] }),
        ),
        "/v2/escalations" => (
            200,
            json!({ "data": [{
                "id": "OE1", "name": "SRE Escalation", "ownerTeam": { "id": "OT1" },
                "repeat": { "waitInterval": 10, "count": 1 },
                "rules": [
                    { "condition": "if-not-acked", "notifyType": "default", "delay": { "timeAmount": 0, "timeUnit": "minutes" },
                      "recipient": { "type": "schedule", "id": "OS1" } },
                    { "condition": "if-not-acked", "notifyType": "default", "delay": { "timeAmount": 5, "timeUnit": "minutes" },
                      "recipient": { "type": "team", "id": "OT1" } },
                    { "condition": "if-not-acked", "notifyType": "default", "delay": { "timeAmount": 5, "timeUnit": "minutes" },
                      "recipient": { "type": "user", "id": "OU100", "username": "person100@example.com" } }
                ]
            }] }),
        ),
        "/v1/services" => (
            200,
            json!({ "data": [{ "id": "OV1", "name": "Payments", "teamId": "OT1" }], "totalCount": 1 }),
        ),
        _ => (404, json!({ "message": "Not Found" })),
    }
}

// ---------------------------------------------------------------------------
// The project, the person, and the steps of a run.
// ---------------------------------------------------------------------------

struct Project {
    pool: PgPool,
    settings: RunSettings,
    service: Arc<ou_db_pg::PgService>,
    project_id: String,
    owner_id: String,
    props: InteractionProps,
    deps: ou_workers::ExecutorDeps,
    _services: Services,
}

async fn project() -> TestResult<Option<Project>> {
    let Some(services) = Services::start().await? else {
        return Ok(None);
    };
    let composition = composition(&services, &[]).await?;
    let deps = workers::executor_deps(&composition, false);
    let service = Arc::clone(&deps.service);
    let pool = deps.pool.clone();
    // The person who signs up and makes the project, and so owns it.
    let owner = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'owner@import.test', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(owner)
    .bind(format!("usr-{}", owner.simple()))
    .execute(&pool)
    .await?;
    let owner_id = owner.to_string();
    let created = composition
        .database
        .service()
        .create(
            find_table("Project").ok_or("the Project table")?,
            json!({ "name": "Import Co", "createdByUserId": owner_id })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            &InteractionProps {
                user_id: Some(owner_id.clone()),
                ..InteractionProps::root()
            },
            Vec::new(),
        )
        .await?
        .record;
    let project_id = created
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("the project's id")?;
    let settings = run_settings(&deps);
    let props = runs::member_props(&pool, &settings, &project_id, &owner_id)
        .await?
        .ok_or("the owner is a member")?;
    Ok(Some(Project {
        pool,
        settings,
        service,
        project_id,
        owner_id,
        props,
        deps,
        _services: services,
    }))
}

impl Project {
    fn executor(&self, transport: LocalTransport) -> ExecuteDeps {
        ExecuteDeps {
            pool: self.pool.clone(),
            service: Arc::clone(&self.service),
            settings: self.settings.clone(),
            transport: Arc::new(transport),
            pacer: Arc::new(RealPacer),
        }
    }

    async fn queued_job(&self, run_id: &str, phase: &str) -> TestResult<Value> {
        let payload: Value = sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs" WHERE "queue" = 'Worker' AND "idempotency_key" = $1"#,
        )
        .bind(format!("ToolImport:RunToolImport:{run_id}:{phase}"))
        .fetch_one(&self.pool)
        .await?;
        Ok(payload)
    }

    async fn run(&self, run_id: &str) -> TestResult<sqlx::postgres::PgRow> {
        Ok(sqlx::query(
            r#"SELECT "status", "apiKey", "snapshot", "report", "error", "accountName", "progress"
                 FROM "ToolImportRun" WHERE "_id" = $1::uuid"#,
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn plan(&self, run_id: &str) -> TestResult<Value> {
        let answer = runs::get_run(
            &self.pool,
            &RbacEngine::new(),
            false,
            &self.props,
            &self.project_id,
            &self.owner_id,
            true,
            run_id,
            Utc::now(),
        )
        .await?;
        Ok(answer)
    }

    async fn count(&self, sql: &'static str, binds: &[&str]) -> TestResult<i64> {
        let mut query = sqlx::query_scalar::<_, i64>(sql);
        for bind in binds {
            query = query.bind(*bind);
        }
        Ok(query.fetch_one(&self.pool).await?)
    }

    async fn id_of(&self, table: &str, name: &str) -> TestResult<String> {
        let sql = format!(
            r#"SELECT "_id"::text FROM "{table}" WHERE "projectId" = $1::uuid AND "name" = $2 AND "deletedAt" IS NULL"#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&self.project_id)
            .bind(name)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn user_id(&self, email: &str) -> TestResult<String> {
        Ok(
            sqlx::query_scalar(r#"SELECT "_id"::text FROM "User" WHERE "email" = $1"#)
                .bind(email)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Reads with `body`, on a worker, and answers the preview.
    async fn read(&self, transport: LocalTransport, body: Value) -> TestResult<(String, Value)> {
        let run_id = runs::start_read(
            &self.pool,
            &self.settings,
            &self.project_id,
            &self.owner_id,
            &body,
            Utc::now(),
        )
        .await?;
        let job = self.queued_job(&run_id, "read").await?;
        assert_eq!(job["jobName"], "ToolImport:RunToolImport");
        assert_eq!(job["data"]["runId"], json!(run_id));
        let stored: Option<String> = self.run(&run_id).await?.try_get("apiKey")?;
        let stored = stored.ok_or("the key is kept while the tool is read")?;
        assert!(
            stored.starts_with("U2FsdGVkX1"),
            "the key is kept encrypted"
        );
        let outcome = runs::execute_run(&self.executor(transport), &run_id).await?;
        let run = self.run(&run_id).await?;
        let error: Option<String> = run.try_get("error")?;
        assert_eq!(outcome, ExecuteOutcome::Read, "{error:?}");
        assert_eq!(run.try_get::<String, _>("status")?, "ReadyToReview");
        assert_eq!(
            run.try_get::<Option<String>, _>("apiKey")?,
            None,
            "the key is dropped once read"
        );
        Ok((run_id.clone(), self.plan(&run_id).await?))
    }

    /// Imports what the preview ticks, on a worker, and answers the report.
    async fn import(
        &self,
        transport: LocalTransport,
        run_id: &str,
        plan: &Value,
    ) -> TestResult<Value> {
        let selected: Vec<Value> = plan["plan"]["items"]
            .as_array()
            .ok_or("the plan's items")?
            .iter()
            .filter(|item| item["isSelectedByDefault"] == json!(true))
            .map(|item| item["key"].clone())
            .collect();
        let invite_team = plan["plan"]["defaultInviteTeamId"].clone();
        runs::start_import(
            &self.pool,
            &self.project_id,
            &self.owner_id,
            run_id,
            &json!({ "selectedKeys": selected, "inviteTeamId": invite_team }),
            Utc::now(),
        )
        .await?;
        let job = self.queued_job(run_id, "import").await?;
        assert_eq!(job["data"]["runId"], json!(run_id));
        let outcome = runs::execute_run(&self.executor(transport), run_id).await?;
        let run = self.run(run_id).await?;
        let error: Option<String> = run.try_get("error")?;
        assert_eq!(outcome, ExecuteOutcome::Imported, "{error:?}");
        assert_eq!(run.try_get::<String, _>("status")?, "Completed");
        assert_eq!(
            run.try_get::<Option<Value>, _>("snapshot")?,
            None,
            "what was read is dropped"
        );
        Ok(self.plan(run_id).await?["report"].clone())
    }
}

fn item<'a>(items: &'a Value, key: &str) -> TestResult<&'a Value> {
    items
        .as_array()
        .and_then(|items| items.iter().find(|item| item["key"] == json!(key)))
        .ok_or_else(|| format!("no item {key} in {items}").into())
}

fn outcome_of(report: &Value, key: &str) -> TestResult<String> {
    Ok(item(&report["items"], key)?["outcome"]
        .as_str()
        .unwrap_or_default()
        .to_string())
}

#[tokio::test]
async fn a_pagerduty_account_is_read_and_imported_with_its_people_rules_and_layers() -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let (transport, seen) = serve("api.pagerduty.com", "Token token=pd-key", pagerduty).await?;
    let (run_id, preview) = project
        .read(
            transport.clone(),
            json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key" }),
        )
        .await?;

    // Every page was read: the third person is on the second page.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert!(
        requests
            .iter()
            .any(|uri| uri.starts_with("/users") && uri.contains("offset=2")),
        "{requests:?}"
    );
    assert_eq!(preview["run"]["accountName"], "acme");
    let items = &preview["plan"]["items"];
    for key in ["Person:PU1", "Person:PU2", "Person:PU3"] {
        assert_eq!(item(items, key)?["action"], "Invite", "{key}");
        assert_eq!(item(items, key)?["isSelectedByDefault"], true, "{key}");
    }
    assert_eq!(item(items, "Team:PT1")?["action"], "Create");
    assert_eq!(
        item(items, "OnCallSchedule:PS1")?["summary"]["layerCount"],
        1
    );
    assert_eq!(item(items, "OnCallPolicy:PP1")?["summary"]["levelCount"], 2);
    assert_eq!(item(items, "Service:PV1")?["action"], "Create");
    // A service turned off in PagerDuty is offered, not ticked.
    assert_eq!(item(items, "Service:PV2")?["isSelectedByDefault"], false);

    let report = project.import(transport, &run_id, &preview).await?;
    for key in ["Person:PU1", "Person:PU2", "Person:PU3"] {
        assert_eq!(outcome_of(&report, key)?, "Invited", "{key}");
    }
    for key in [
        "Team:PT1",
        "OnCallSchedule:PS1",
        "OnCallPolicy:PP1",
        "Service:PV1",
    ] {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    assert_eq!(outcome_of(&report, "Service:PV2")?, "Skipped");
    assert_eq!(
        item(&report["items"], "Service:PV2")?["reason"]["code"],
        "NotSelected"
    );

    let ann = project.user_id("ann@example.com").await?;
    let bob = project.user_id("bob@example.com").await?;
    let cy = project.user_id("cy@example.com").await?;
    let invite_team = preview["plan"]["defaultInviteTeamId"]
        .as_str()
        .ok_or("an invite team")?
        .to_string();
    for user in [&ann, &bob, &cy] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#, &[&invite_team, user])
                .await?,
            1,
            "invited to the members team"
        );
    }

    let team = project.id_of("Team", "Platform").await?;
    for user in [&ann, &bob] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#, &[&team, user])
                .await?,
            1,
            "on the team"
        );
    }

    let schedule = project.id_of("OnCallDutyPolicySchedule", "Primary").await?;
    let timezone: Option<String> = sqlx::query_scalar(
        r#"SELECT "timezone" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1::uuid"#,
    )
    .bind(&schedule)
    .fetch_one(&project.pool)
    .await?;
    assert_eq!(timezone.as_deref(), Some("Europe/Berlin"));
    let layer = sqlx::query(
        r#"SELECT "_id"::text AS id, "name", "rotation", "startsAt" FROM "OnCallDutyPolicyScheduleLayer"
            WHERE "onCallDutyPolicyScheduleId" = $1::uuid"#,
    )
    .bind(&schedule)
    .fetch_one(&project.pool)
    .await?;
    assert_eq!(layer.try_get::<String, _>("name")?, "Weekly");
    let rotation: Value = layer.try_get("rotation")?;
    assert_eq!(rotation["value"]["intervalType"], "Week", "{rotation}");
    let layer_id: String = layer.try_get("id")?;
    let layer_users: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "OnCallDutyPolicyScheduleLayerUser"
            WHERE "onCallDutyPolicyScheduleLayerId" = $1::uuid ORDER BY "order""#,
    )
    .bind(&layer_id)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(layer_users, vec![ann.clone(), bob.clone()]);
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleOwnerTeam" WHERE "onCallDutyPolicyScheduleId" = $1::uuid AND "teamId" = $2::uuid"#, &[&schedule, &team])
            .await?,
        1
    );

    let policy = project.id_of("OnCallDutyPolicy", "Default").await?;
    let repeat = sqlx::query(r#"SELECT "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes" FROM "OnCallDutyPolicy" WHERE "_id" = $1::uuid"#)
        .bind(&policy)
        .fetch_one(&project.pool)
        .await?;
    assert_eq!(repeat.try_get::<Option<bool>, _>(0)?, Some(true));
    assert_eq!(repeat.try_get::<Option<i32>, _>(1)?, Some(2));
    let rules = sqlx::query(
        r#"SELECT "_id"::text AS id, "escalateAfterInMinutes", "order" FROM "OnCallDutyPolicyEscalationRule"
            WHERE "onCallDutyPolicyId" = $1::uuid ORDER BY "order""#,
    )
    .bind(&policy)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(rules.len(), 2);
    assert_eq!(
        rules[0].try_get::<Option<i32>, _>("escalateAfterInMinutes")?,
        Some(10)
    );
    assert_eq!(
        rules[1].try_get::<Option<i32>, _>("escalateAfterInMinutes")?,
        Some(15)
    );
    let first_rule: String = rules[0].try_get("id")?;
    let second_rule: String = rules[1].try_get("id")?;
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "userId" = $2::uuid"#, &[&first_rule, &ann])
            .await?,
        1,
        "the first rule pages Ann"
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleSchedule" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "onCallDutyPolicyScheduleId" = $2::uuid"#, &[&first_rule, &schedule])
            .await?,
        1,
        "and whoever is on call in Primary"
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "userId" = $2::uuid"#, &[&second_rule, &cy])
            .await?,
        1,
        "the second rule pages Cy"
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyOwnerTeam" WHERE "onCallDutyPolicyId" = $1::uuid AND "teamId" = $2::uuid"#, &[&policy, &team])
            .await?,
        1
    );

    let service = project.id_of("Service", "Checkout API").await?;
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "ServiceOwnerTeam" WHERE "serviceId" = $1::uuid AND "teamId" = $2::uuid AND "isOwnerNotified" = true"#, &[&service, &team])
            .await?,
        1,
        "the owner is added, and not told of each imported record"
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "Service" WHERE "projectId" = $1::uuid AND "name" = 'Legacy'"#, &[&project.project_id])
            .await?,
        0,
        "what was not ticked is not made"
    );

    // Every record made is remembered, finished, against this run.
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#, &[&run_id])
            .await?,
        7
    );

    // Read again, everything is there already: nothing is made twice.
    let (transport, _) = serve("api.pagerduty.com", "Token token=pd-key", pagerduty).await?;
    let (_, again) = project
        .read(
            transport,
            json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key" }),
        )
        .await?;
    let again_items = &again["plan"]["items"];
    assert_eq!(item(again_items, "Team:PT1")?["action"], "AlreadyImported");
    assert_eq!(
        item(again_items, "OnCallPolicy:PP1")?["action"],
        "AlreadyImported"
    );
    assert_eq!(item(again_items, "Person:PU1")?["action"], "Match");
    Ok(())
}

#[tokio::test]
async fn an_opsgenie_account_is_read_page_by_page_and_imported() -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let (transport, seen) = serve("api.opsgenie.com", "GenieKey og-key", opsgenie).await?;
    let (run_id, preview) = project
        .read(
            transport.clone(),
            json!({ "source": "OpsGenie", "region": "US", "apiKey": "og-key" }),
        )
        .await?;
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert!(
        requests
            .iter()
            .any(|uri| uri.starts_with("/v2/users") && uri.contains("offset=100")),
        "{requests:?}"
    );
    assert_eq!(preview["run"]["accountName"], "acme-ops");
    let items = &preview["plan"]["items"];
    // The 101st person, on the second page, is on the team and paged.
    assert_eq!(item(items, "Person:OU100")?["isSelectedByDefault"], true);
    assert_eq!(item(items, "Person:OU50")?["isSelectedByDefault"], false);

    let report = project.import(transport, &run_id, &preview).await?;
    for key in [
        "Team:OT1",
        "OnCallSchedule:OS1",
        "OnCallPolicy:OE1",
        "Service:OV1",
    ] {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    assert_eq!(outcome_of(&report, "Person:OU50")?, "Skipped");

    let p1 = project.user_id("person1@example.com").await?;
    let p2 = project.user_id("person2@example.com").await?;
    let p100 = project.user_id("person100@example.com").await?;
    let team = project.id_of("Team", "SRE").await?;
    for user in [&p1, &p100] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#, &[&team, user])
                .await?,
            1
        );
    }
    let schedule = project
        .id_of("OnCallDutyPolicySchedule", "SRE On-Call")
        .await?;
    let layer = sqlx::query(
        r#"SELECT "_id"::text AS id, "restrictionTimes" FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1::uuid"#,
    )
    .bind(&schedule)
    .fetch_one(&project.pool)
    .await?;
    let restriction: Value = layer.try_get("restrictionTimes")?;
    assert_eq!(
        restriction["value"]["restrictionType"], "Daily",
        "{restriction}"
    );
    let layer_id: String = layer.try_get("id")?;
    let layer_users: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "OnCallDutyPolicyScheduleLayerUser" WHERE "onCallDutyPolicyScheduleLayerId" = $1::uuid ORDER BY "order""#,
    )
    .bind(&layer_id)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(layer_users, vec![p1.clone(), p2.clone()]);

    let policy = project.id_of("OnCallDutyPolicy", "SRE Escalation").await?;
    let rules = sqlx::query(
        r#"SELECT "_id"::text AS id, "escalateAfterInMinutes" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1::uuid ORDER BY "order""#,
    )
    .bind(&policy)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(rules.len(), 2);
    assert_eq!(
        rules[0].try_get::<Option<i32>, _>("escalateAfterInMinutes")?,
        Some(5)
    );
    assert_eq!(
        rules[1].try_get::<Option<i32>, _>("escalateAfterInMinutes")?,
        Some(10)
    );
    let first: String = rules[0].try_get("id")?;
    let second: String = rules[1].try_get("id")?;
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleSchedule" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "onCallDutyPolicyScheduleId" = $2::uuid"#, &[&first, &schedule])
            .await?,
        1
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleTeam" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "teamId" = $2::uuid"#, &[&second, &team])
            .await?,
        1
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "userId" = $2::uuid"#, &[&second, &p100])
            .await?,
        1
    );
    let service = project.id_of("Service", "Payments").await?;
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "ServiceOwnerTeam" WHERE "serviceId" = $1::uuid AND "teamId" = $2::uuid"#, &[&service, &team])
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_list_the_key_may_not_read_is_said_and_a_refused_key_fails_the_read() -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let (transport, _) = serve(
        "api.pagerduty.com",
        "Token token=pd-key",
        pagerduty_without_services,
    )
    .await?;
    let (_, preview) = project
        .read(
            transport,
            json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key" }),
        )
        .await?;
    let notes = preview["plan"]["notes"]
        .as_array()
        .ok_or("the plan's notes")?;
    assert!(
        notes
            .iter()
            .any(|note| note["code"] == "CouldNotRead" && note["values"]["kind"] == "Service"),
        "the services that could not be read are said: {notes:?}"
    );
    assert!(
        item(&preview["plan"]["items"], "Team:PT1").is_ok(),
        "the rest was read"
    );

    // A key PagerDuty refuses fails the read, in words that never hold it.
    let (transport, _) = serve("api.pagerduty.com", "Token token=other-key", pagerduty).await?;
    let run_id = runs::start_read(
        &project.pool,
        &project.settings,
        &project.project_id,
        &project.owner_id,
        &json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key-refused" }),
        Utc::now(),
    )
    .await?;
    let outcome = runs::execute_run(&project.executor(transport), &run_id).await?;
    let ExecuteOutcome::Failed(message) = outcome else {
        return Err(format!("expected the read to fail, got {outcome:?}").into());
    };
    assert!(
        message.starts_with("PagerDuty did not accept the API key."),
        "{message}"
    );
    assert!(!message.contains("pd-key-refused"));
    let run = project.run(&run_id).await?;
    assert_eq!(run.try_get::<String, _>("status")?, "Failed");
    assert_eq!(run.try_get::<Option<String>, _>("apiKey")?, None);
    Ok(())
}

#[tokio::test]
async fn runs_are_stopped_swept_and_never_block_a_later_import() -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let pool = &project.pool;
    // A tool no reader is ported for is refused before anything is kept.
    let refused = runs::start_read(
        pool,
        &project.settings,
        &project.project_id,
        &project.owner_id,
        &json!({ "source": "SplunkOnCall", "apiKeyId": "id", "apiKey": "k" }),
        Utc::now(),
    )
    .await
    .err()
    .ok_or("Splunk On-Call is refused")?;
    assert!(refused.to_string().contains("issues/14473"), "{refused}");

    // A read that went quiet 2 hours ago does not block the next one: it is failed.
    let stale = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ToolImportRun" ("_id", "version", "projectId", "source", "status", "apiKey", "createdByUserId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2::uuid, 'PagerDuty', 'Reading', 'U2FsdGVkX1secret', $3::uuid, $4, $4)"#,
    )
    .bind(stale)
    .bind(&project.project_id)
    .bind(&project.owner_id)
    .bind(Utc::now() - Duration::hours(2))
    .execute(pool)
    .await?;
    let run_id = runs::start_read(
        pool,
        &project.settings,
        &project.project_id,
        &project.owner_id,
        &json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key" }),
        Utc::now(),
    )
    .await?;
    let stale_run = project.run(&stale.to_string()).await?;
    assert_eq!(stale_run.try_get::<String, _>("status")?, "Failed");
    assert_eq!(stale_run.try_get::<Option<String>, _>("apiKey")?, None);

    // While it reads, another read is refused.
    let busy = runs::start_read(
        pool,
        &project.settings,
        &project.project_id,
        &project.owner_id,
        &json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key" }),
        Utc::now(),
    )
    .await
    .err()
    .ok_or("a second read is refused")?;
    assert_eq!(
        busy.to_string(),
        "Another import is running in this project. Wait for it to finish, then try again."
    );

    // Stopped while reading, the job then has nothing to do and makes nothing.
    runs::cancel(
        pool,
        &project.project_id,
        &project.owner_id,
        &run_id,
        Utc::now(),
    )
    .await?;
    let (transport, seen) = serve("api.pagerduty.com", "Token token=pd-key", pagerduty).await?;
    assert_eq!(
        runs::execute_run(&project.executor(transport), &run_id).await?,
        ExecuteOutcome::Nothing
    );
    assert!(
        seen.lock().map_err(|_| "the requests")?.is_empty(),
        "nothing was read"
    );
    let cancelled = project.run(&run_id).await?;
    assert_eq!(cancelled.try_get::<String, _>("status")?, "Cancelled");
    assert_eq!(cancelled.try_get::<Option<String>, _>("apiKey")?, None);

    // An import stopped part way is given up; what it made stays, and an
    // import read again picks up from it.
    let (transport, _) = serve("api.pagerduty.com", "Token token=pd-key", pagerduty).await?;
    let (importing, preview) = project
        .read(
            transport,
            json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key" }),
        )
        .await?;
    runs::start_import(
        pool,
        &project.project_id,
        &project.owner_id,
        &importing,
        &json!({ "selectedKeys": ["Team:PT1"], "inviteTeamId": preview["plan"]["defaultInviteTeamId"] }),
        Utc::now(),
    )
    .await?;
    runs::cancel(
        pool,
        &project.project_id,
        &project.owner_id,
        &importing,
        Utc::now(),
    )
    .await?;
    assert_eq!(
        project
            .run(&importing)
            .await?
            .try_get::<String, _>("status")?,
        "Cancelled"
    );

    // The sweep: an import nothing was heard from for 90 minutes fails, and
    // a preview older than a day expires.
    let quiet = Uuid::new_v4();
    let old_preview = Uuid::new_v4();
    for (id, status, age) in [
        (quiet, "Importing", Duration::minutes(91)),
        (old_preview, "ReadyToReview", Duration::hours(25)),
    ] {
        sqlx::query(
            r#"INSERT INTO "ToolImportRun" ("_id", "version", "projectId", "source", "status", "snapshot", "createdByUserId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2::uuid, 'PagerDuty', $3, '{}'::jsonb, $4::uuid, $5, $5)"#,
        )
        .bind(id)
        .bind(&project.project_id)
        .bind(status)
        .bind(&project.owner_id)
        .bind(Utc::now() - age)
        .execute(pool)
        .await?;
    }
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_platform::register_executors(&mut registry, &project.deps);
    let sweep_spec =
        find_job_spec("ToolImport:SweepStaleToolImports", false).ok_or("the sweep's spec")?;
    let context = WorkerJobContext::new(
        "ToolImport:SweepStaleToolImports",
        QueueName::Worker,
        json!({}),
        JobDeadline::new(None),
    );
    registry
        .resolve(sweep_spec)
        .execute(sweep_spec, &context)
        .await?;
    let swept = project.run(&quiet.to_string()).await?;
    assert_eq!(swept.try_get::<String, _>("status")?, "Failed");
    assert_eq!(
        swept.try_get::<Option<String>, _>("error")?.as_deref(),
        Some("The import stopped before it finished. What it created is kept: run the import again to bring over the rest.")
    );
    assert_eq!(swept.try_get::<Option<Value>, _>("snapshot")?, None);
    assert_eq!(
        project
            .run(&old_preview.to_string())
            .await?
            .try_get::<String, _>("status")?,
        "Expired"
    );

    // The job a server queues is the platform's: a run with nothing to do is said so.
    let run_spec = find_job_spec("ToolImport:RunToolImport", false).ok_or("the run's spec")?;
    let context = WorkerJobContext::new(
        "ToolImport:RunToolImport",
        QueueName::Worker,
        json!({ "jobName": "ToolImport:RunToolImport", "data": { "runId": importing } }),
        JobDeadline::new(None),
    );
    let result = registry
        .resolve(run_spec)
        .execute(run_spec, &context)
        .await?;
    assert!(
        result.summary.contains("had nothing to do"),
        "{}",
        result.summary
    );
    Ok(())
}
