//! Whether a reminder rule is on, as the Dashboard's form and list write and read it over the
//! API, and as the job that sends reminders reads it.

use super::incidents_rules_maintenance_pg::{
    all_hooks, build_executor_deps, build_service, ensure_ou_jobs_table, id_of, obj,
    run_domain_job, seed_project, table, work_out_next_reminders, SeededProject, TestResult,
};
use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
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

/// What the form sends for the switch it shows: false for the rule, always, and what it shows
/// inside the conditions (`applyRuleCriteriaLegacySafetyShadow`).
fn as_the_form_sends(name: &str, minutes: i32, shown: bool) -> Value {
    json!({
        "name": name,
        "reminderIntervalInMinutes": minutes,
        "isEnabled": false,
        "criteria": conditions(json!(shown)),
    })
}

fn conditions(is_enabled: Value) -> Value {
    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": is_enabled })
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
        let mut rule = as_the_form_sends("Hourly", 60, true);
        rule["projectId"] = json!(project);
        rule["stopRemindersOnState"] = json!("Resolved");
        let (rule, answer) = pages.create(route, rule).await?;
        assert_eq!(answer["isEnabled"], json!(true), "{answer}");
        assert_eq!(pages.stored(rules, rule).await?, (None, json!(true)));
        let shown = [("Hourly".to_string(), json!(true))];
        assert_eq!(pages.list(route, json!({})).await?, shown);
        assert!(pages.is_reminded_of(records).await?, "{records}");

        // Only the interval changes.
        let edit = as_the_form_sends("Hourly", 30, true);
        assert_eq!(pages.save(route, rule, edit).await?.0, 200);
        assert_eq!(pages.stored(rules, rule).await?, (None, json!(true)));
        assert_eq!(pages.list(route, json!({})).await?, shown);
        assert!(pages.is_reminded_of(records).await?, "{records}");

        // The form's own switch.
        let edit = as_the_form_sends("Hourly", 30, false);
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
            (on, "A: on", None, Some(conditions(json!(true)))),
            (
                Uuid::new_v4(),
                "B: off",
                Some(false),
                Some(conditions(json!(false))),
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

/// What Node's API refuses, in its words: conditions sent without a word on the switch, which
/// would turn the rule off, and conditions taken away, which would leave a rule for every record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_of_conditions_says_whether_the_rule_is_on() -> TestResult {
    let pages = ou_testkit::or_skip!(Pages::open().await?);
    let (route, rules, _) = KINDS[0];
    let mut rule = as_the_form_sends("Hourly", 60, true);
    rule["projectId"] = json!(pages.project.project_id);
    let (rule, _) = pages.create(route, rule).await?;
    let mut criteria = obj(conditions(Value::Null));
    criteria.remove("isEnabled");
    for (data, says) in [
        (
            json!({ "criteria": criteria }),
            "isEnabled must be supplied when updating criteria for this rule.",
        ),
        (
            json!({ "criteria": null }),
            "Configured criteria cannot be cleared from this rule. Save an empty criteria set to match every resource.",
        ),
    ] {
        let (status, answer) = pages.save(route, rule, data).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST.as_u16(), "{answer}");
        assert!(answer.to_string().contains(says), "{answer}");
        assert_eq!(pages.stored(rules, rule).await?, (None, json!(true)));
    }

    // The rule itself may say it, as one made with Terraform does.
    let data = json!({ "criteria": criteria, "isEnabled": false });
    assert_eq!(pages.save(route, rule, data).await?.0, 200);
    let stored = pages.stored(rules, rule).await?;
    assert_eq!(stored, (Some(false), json!(false)));
    let made_on = json!({
        "projectId": pages.project.project_id,
        "name": "Daily",
        "reminderIntervalInMinutes": 1440,
        "isEnabled": true,
        "criteria": criteria,
    });
    let (rule, answer) = pages.create(route, made_on).await?;
    assert_eq!(answer["isEnabled"], json!(true), "{answer}");
    assert_eq!(pages.stored(rules, rule).await?, (None, json!(true)));
    Ok(())
}
