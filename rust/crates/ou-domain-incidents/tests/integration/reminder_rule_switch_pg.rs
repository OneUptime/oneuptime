//! Whether a reminder rule is on, as the Dashboard's form and list write and read it over the
//! API, and as the job that sends reminders reads it.

use super::incidents_rules_maintenance_pg::{
    all_hooks, build_executor_deps, build_service, ensure_ou_jobs_table, id_of, obj,
    run_domain_job, seed_project, table, work_out_next_reminders, SeededProject, TestResult,
};
use axum::body::Body;
use axum::Router;
use http::{Method, Request};
use http_body_util::BodyExt as _;
use ou_base_api::{BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState};
use ou_db_pg::{
    InteractionProps, PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

/// Each kind of rule: its route, its table, and the table of the records it reminds of.
const KINDS: [(&str, &str, &str); 3] = [
    (
        "/incident-reminder-rule",
        "IncidentReminderRule",
        "Incident",
    ),
    ("/alert-reminder-rule", "AlertReminderRule", "Alert"),
    (
        "/scheduled-maintenance-reminder-rule",
        "ScheduledMaintenanceReminderRule",
        "ScheduledMaintenance",
    ),
];

/// A project's Reminder Rules pages, and one open record of each kind.
struct Pages {
    _db: TestPgDatabase,
    pool: PgPool,
    project: SeededProject,
    app: Router,
    key: Uuid,
}

impl Pages {
    async fn open() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        ensure_ou_jobs_table(&pool).await?;
        let project = seed_project(&pool).await?;
        let service = build_service(&pool)?;
        for (record, data) in [
            (
                "Incident",
                json!({ "title": "Checkout is down", "incidentSeverityId": project.sev_high }),
            ),
            (
                "Alert",
                json!({ "title": "Disk is full", "alertSeverityId": project.alert_sev_high }),
            ),
            (
                "ScheduledMaintenance",
                json!({
                    "title": "New switches",
                    "startsAt": "2030-01-01T00:00:00Z",
                    "endsAt": "2030-01-01T02:00:00Z",
                }),
            ),
        ] {
            let mut data = obj(data);
            data.insert("projectId".to_string(), json!(project.project_id));
            service
                .create(table(record)?, data, &InteractionProps::root(), Vec::new())
                .await?;
        }

        let key = Uuid::new_v4();
        let auth = InMemoryAuthResolver::default();
        auth.add_project(ProjectAuthState {
            project_id: project.project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.add_project_api_key(
            key,
            project.project_id.to_string(),
            Uuid::new_v4().to_string(),
            "Reminder rules",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: Arc::new(auth),
            service_config: PgServiceConfig {
                hooks: all_hooks(&pool)?,
                ..PgServiceConfig::default()
            },
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Some(Self {
            _db: db,
            pool,
            project,
            app,
            key,
        }))
    }

    async fn ask(&self, method: Method, path: &str, body: Value) -> TestResult<(u16, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header("content-type", "application/json")
            .header("apikey", self.key.to_string())
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, answer))
    }

    /// Creates a rule on `route`: its id, and what the API answered.
    async fn create(&self, route: &str, rule: Value) -> TestResult<(Uuid, Value)> {
        let (status, answer) = self
            .ask(Method::POST, route, json!({ "data": rule }))
            .await?;
        assert_eq!(status, 200, "{route}: {answer}");
        Ok((id_of(&obj(answer.clone()))?, answer))
    }

    async fn save(&self, route: &str, rule: Uuid, data: Value) -> TestResult<(u16, Value)> {
        let path = format!("{route}/{rule}");
        self.ask(Method::PUT, &path, json!({ "data": data })).await
    }

    /// The rules a list shows, of those `query` asks for: each one's name and its switch.
    async fn list(&self, route: &str, query: Value) -> TestResult<Vec<(String, Value)>> {
        let body = json!({
            "query": query,
            "select": { "name": true, "isEnabled": true },
            "sort": { "name": "ASC" },
        });
        let path = format!("{route}/get-list");
        let (status, answer) = self.ask(Method::POST, &path, body).await?;
        assert_eq!(status, 200, "{route}: {answer}");
        Ok(answer["data"]
            .as_array()
            .ok_or("no list")?
            .iter()
            .map(|rule| {
                let name = rule["name"].as_str().unwrap_or_default().to_string();
                (name, rule["isEnabled"].clone())
            })
            .collect())
    }

    /// What the database holds of the switch: `isEnabled`, and `criteria.isEnabled`.
    async fn stored(&self, rules: &str, rule: Uuid) -> TestResult<(Option<bool>, Value)> {
        let sql = format!(
            r#"SELECT "isEnabled", COALESCE("criteria" -> 'isEnabled', 'null') FROM "{rules}" WHERE "_id" = $1"#
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(rule)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Whether the project's open record in `records` is waiting for a reminder, once the worker
    /// has run what the rules' changes left to it.
    async fn is_reminded_of(&self, records: &str) -> TestResult<bool> {
        let deps = build_executor_deps(&self.pool, build_service(&self.pool)?);
        work_out_next_reminders(&deps).await?;
        let sql = format!(
            r#"SELECT "nextReminderNotificationAt" IS NOT NULL FROM "{records}" WHERE "projectId" = $1"#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.project.project_id)
            .fetch_one(&self.pool)
            .await?)
    }
}

/// What the form sends of a new rule, or of one whose conditions were changed too.
fn as_the_form_sends(name: &str, minutes: i32, shown: bool) -> Value {
    json!({
        "name": name,
        "reminderIntervalInMinutes": minutes,
        "isEnabled": shown,
        "criteria": conditions(),
    })
}

/// What the form of an older version sends: false for the rule, always, and what it shows inside
/// the conditions.
fn as_an_older_form_sends(name: &str, minutes: i32, shown: bool) -> Value {
    json!({
        "name": name,
        "reminderIntervalInMinutes": minutes,
        "isEnabled": false,
        "criteria": conditions_of_a_rule_that_is(shown),
    })
}

fn conditions() -> Value {
    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [] })
}

fn conditions_of_a_rule_that_is(on: bool) -> Value {
    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": on })
}

/// A rule made in the Dashboard is on, for each kind of record: the list shows it so, an open
/// record waits for its reminder, and the job sends that. A later save of the form leaves the
/// rule on, unless the form was switched off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_the_form_saves_is_on_and_reminds() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::open().await?);
    let project = pages.project.project_id;
    for (route, rules, records) in KINDS {
        assert!(!pages.is_reminded_of(records).await?, "{records}");
        // The form of a new rule has no switch.
        let mut rule = obj(as_the_form_sends("Hourly", 60, true));
        rule.remove("isEnabled");
        rule.insert("projectId".to_string(), json!(project));
        let (rule, answer) = pages.create(route, Value::Object(rule)).await?;
        assert_eq!(answer["isEnabled"], json!(true), "{answer}");
        assert_eq!(pages.stored(rules, rule).await?, (None, json!(true)));
        let shown = [("Hourly".to_string(), json!(true))];
        assert_eq!(pages.list(route, json!({})).await?, shown);
        assert!(pages.is_reminded_of(records).await?, "{records}");

        // Only the interval changes.
        let edit = json!({ "reminderIntervalInMinutes": 30, "isEnabled": true });
        assert_eq!(pages.save(route, rule, edit).await?.0, 200);
        assert_eq!(pages.stored(rules, rule).await?, (None, json!(true)));
        assert_eq!(pages.list(route, json!({})).await?, shown);
        assert!(pages.is_reminded_of(records).await?, "{records}");

        // The form's own switch, in one that was open while the server was updated.
        let edit = as_an_older_form_sends("Hourly", 30, false);
        assert_eq!(pages.save(route, rule, edit).await?.0, 200);
        assert_eq!(
            pages.stored(rules, rule).await?,
            (Some(false), json!(false))
        );
        assert!(!pages.is_reminded_of(records).await?, "{records}");
        let edit = as_the_form_sends("Hourly", 30, true);
        assert_eq!(pages.save(route, rule, edit).await?.0, 200);
        assert!(pages.is_reminded_of(records).await?, "{records}");
    }

    sqlx::query(
        r#"UPDATE "Incident" SET "nextReminderNotificationAt" = NOW() - INTERVAL '1 minute'"#,
    )
    .execute(&pages.pool)
    .await?;
    let deps = build_executor_deps(&pages.pool, build_service(&pages.pool)?);
    let job = "IncidentOwner:SendUnresolvedReminderNotification";
    assert_eq!(run_domain_job(&deps, job).await?, 1);
    Ok(())
}

/// A rule from before the upgrade, as Node stored it - on is an empty `isEnabled` - reads as it
/// runs, is found by it, and is switched in the row's menu; a form saved after that keeps the
/// answer, and so does one that sends back the conditions it read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_from_before_the_upgrade_reads_as_it_runs() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::open().await?);
    let project = pages.project.project_id;
    for (route, rules, records) in KINDS {
        let on = Uuid::new_v4();
        for (rule, name, is_enabled, criteria) in [
            (on, "A: on", None, Some(conditions_of_a_rule_that_is(true))),
            (
                Uuid::new_v4(),
                "B: off",
                Some(false),
                Some(conditions_of_a_rule_that_is(false)),
            ),
            (
                Uuid::new_v4(),
                "C: on, without conditions",
                Some(true),
                None,
            ),
            (
                Uuid::new_v4(),
                "D: off, without conditions",
                Some(false),
                None,
            ),
        ] {
            let sql = format!(
                r#"INSERT INTO "{rules}" ("_id", "version", "projectId", "name", "order", "reminderIntervalInMinutes", "stopRemindersOnState", "isEnabled", "criteria")
                   VALUES ($1, 1, $2, $3, 1, 60, 'Resolved', $4, $5)"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(rule)
                .bind(project)
                .bind(name)
                .bind(is_enabled)
                .bind(criteria)
                .execute(&pages.pool)
                .await?;
        }
        let shown = |name: &str, is_on: bool| (name.to_string(), json!(is_on));
        let on_rules = [
            shown("A: on", true),
            shown("C: on, without conditions", true),
        ];
        let off_rules = [
            shown("B: off", false),
            shown("D: off, without conditions", false),
        ];
        let query = json!({ "isEnabled": true });
        assert_eq!(pages.list(route, query.clone()).await?, on_rules);
        let query_off = json!({ "isEnabled": false });
        assert_eq!(pages.list(route, query_off).await?, off_rules);
        let path = format!("{route}/count");
        let (_, count) = pages
            .ask(Method::POST, &path, json!({ "query": query }))
            .await?;
        assert_eq!(count["count"], json!(2), "{count}");

        // Disable, a save of the form, Enable, a save of the form.
        for (is_on, stored) in [
            (false, (Some(false), json!(false))),
            (true, (None, json!(true))),
        ] {
            let switch = json!({ "isEnabled": is_on });
            let (status, answer) = pages.save(route, on, switch).await?;
            assert_eq!(status, 200, "{answer}");
            assert_eq!(pages.stored(rules, on).await?, stored);
            let edit = as_the_form_sends("A: on", 45, is_on);
            assert_eq!(pages.save(route, on, edit).await?.0, 200);
            assert_eq!(pages.stored(rules, on).await?, stored);
            let all = pages.list(route, json!({})).await?;
            assert_eq!(all[0], shown("A: on", is_on));
        }
        assert!(pages.is_reminded_of(records).await?, "{records}");

        // Several rules in one write: each is stored as its own conditions ask for.
        for is_on in [false, true] {
            let service = build_service(&pages.pool)?;
            let every_rule = obj(json!({ "projectId": project }));
            let switch = obj(json!({ "isEnabled": is_on }));
            let root = InteractionProps::root();
            service
                .update_by(
                    table(rules)?,
                    ou_db_pg::UpdateBy::new(every_rule, switch, root),
                )
                .await?;
            let all = pages.list(route, json!({})).await?;
            assert_eq!(all.len(), 4);
            assert!(all.iter().all(|rule| rule.1 == json!(is_on)), "{all:?}");
        }
    }
    Ok(())
}

/// Conditions that say nothing of the switch, as Terraform sends those it changes, leave it as it
/// is, and so does taking them off the rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_the_conditions_leaves_the_switch_as_it_is() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::open().await?);
    let project = pages.project.project_id;
    let (route, rules, _) = KINDS[0];
    let severe = json!([{
        "field": "incidentSeverities",
        "operator": "HasAnyOf",
        "value": [pages.project.sev_high],
    }]);
    let mut criteria = conditions();
    criteria["filters"] = severe;
    for (name, is_on, stored) in [
        ("On", true, (None, json!(true))),
        ("Off", false, (Some(false), json!(false))),
    ] {
        for form in [as_the_form_sends, as_an_older_form_sends] {
            let mut rule = form(name, 60, is_on);
            rule["projectId"] = json!(project);
            let (rule, answer) = pages.create(route, rule).await?;
            assert_eq!(answer["isEnabled"], json!(is_on), "{answer}");
            let data = json!({ "criteria": criteria });
            let (status, answer) = pages.save(route, rule, data).await?;
            assert_eq!(status, 200, "{answer}");
            assert_eq!(pages.stored(rules, rule).await?, stored);

            let severities = json!([{ "_id": pages.project.sev_high }]);
            let data = json!({ "criteria": null, "incidentSeverities": severities });
            let (status, answer) = pages.save(route, rule, data).await?;
            assert_eq!(status, 200, "{answer}");
            let without = (Some(is_on), Value::Null);
            assert_eq!(pages.stored(rules, rule).await?, without);
            let edit = form(name, 60, is_on);
            assert_eq!(pages.save(route, rule, edit).await?.0, 200);
            assert_eq!(pages.stored(rules, rule).await?, stored);
        }
    }

    // Rules of which some are on: no one answer is right for all of them.
    let service = build_service(&pages.pool)?;
    let of_all = |data: Value| {
        ou_db_pg::UpdateBy::new(
            obj(json!({ "projectId": project })),
            obj(data),
            InteractionProps::root(),
        )
    };
    let given = json!({ "criteria": criteria });
    let refused = service
        .update_by(table(rules)?, of_all(given.clone()))
        .await;
    let refused = refused.err().ok_or("the rules were changed")?.to_string();
    let says =
        "Some of these rules are on and some are off. Send isEnabled together with criteria.";
    assert!(refused.contains(says), "{refused}");
    let mut with_switch = given;
    with_switch["isEnabled"] = json!(false);
    assert_eq!(
        service
            .update_by(table(rules)?, of_all(with_switch))
            .await?,
        4
    );
    let all = pages.list(route, json!({})).await?;
    assert!(all.iter().all(|rule| rule.1 == json!(false)), "{all:?}");
    Ok(())
}
