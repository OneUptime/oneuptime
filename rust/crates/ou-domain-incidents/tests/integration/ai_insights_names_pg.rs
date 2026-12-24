//! AI Insights and AI Results, asked over HTTP on PostgreSQL by people who may read some of the
//! project's records and not others. A monitor, a service, a finding, a held page or a pull
//! request is told to those alone who may read it where it is listed itself.

use crate::ai_outcomes_pg::{ago, ids_of, world_with, TestResult, World, CANNOT_READ};
use crate::on_call_world::run_sql;
use axum::http::{HeaderMap, StatusCode};
use chrono::Duration;
use ou_ai::hooks::register_model_hooks;
use ou_base_api::ProjectAuthState;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{PermissionScope, PgHookRegistry, PlanType, UserPermission};
use serde_json::{json, Value};
use uuid::Uuid;

/// The kinds of record whose AI Insights there are, as their addresses name them.
const KINDS: [&str; 2] = ["incident", "alert"];

/// The findings of AI Insights that are open: their titles and states, the newest first.
const OPEN_FINDINGS: [(&str, &str); 3] = [
    ("Nobody's logs got louder", "FixOpened"),
    ("Checkout got slower", "Detected"),
    ("Payroll got slower", "ActionRequired"),
];

/// A monitor and a service of the project.
struct Watched {
    monitor: Uuid,
    service: Uuid,
}

/// The monitor "`name` probe" and the service "`name` service", both with `label` if there is one.
async fn watched(w: &World, name: &str, label: Option<Uuid>) -> TestResult<Watched> {
    let [monitor, service] = [(); 2].map(|()| Uuid::new_v4());
    let project = w.project;
    let mut sql = format!(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
               "priority", "isOperationalState")
           VALUES ('{project}', 1, '{project}', 'Operational', 'operational', '#00ff00', 1, TRUE)
           ON CONFLICT DO NOTHING;
           INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId")
           VALUES ('{monitor}', 1, '{project}', '{name} probe', '{monitor}', 'Manual', '{project}');
           INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{service}', 1, '{project}', '{name} service', '{service}');"#
    );
    if let Some(label) = label {
        sql.push_str(&format!(
            r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ('{monitor}', '{label}');
               INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ('{service}', '{label}');"#
        ));
    }
    run_sql(&w.pool, sql).await?;
    Ok(Watched { monitor, service })
}

/// Three incidents and three alerts titled `title`, each about `watched`.
async fn raise(w: &World, title: &str, watched: &Watched) -> TestResult {
    let Watched { monitor, service } = watched;
    let (project, at) = (w.project, ago(Duration::days(2)));
    let mut sql = format!(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ('{project}', 1, '{project}', 'Created', '#000000', 1) ON CONFLICT DO NOTHING;
           INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{project}', 1, '{project}', 'High', 'high', '#000000', 1) ON CONFLICT DO NOTHING;"#
    );
    for _ in 0..3 {
        let (incident, alert) = (w.incident(title, None).await?, Uuid::new_v4());
        sql.push_str(&format!(
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{incident}', '{monitor}');
               INSERT INTO "IncidentService" ("incidentId", "serviceId") VALUES ('{incident}', '{service}');
               INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                   "alertSeverityId", "monitorId", "createdAt")
               VALUES ('{alert}', 1, '{project}', '{title}', '{project}', '{project}', '{monitor}', '{at}');
               INSERT INTO "AlertService" ("alertId", "serviceId") VALUES ('{alert}', '{service}');"#
        ));
    }
    run_sql(&w.pool, sql).await
}

/// What AI Insights of the incidents or the alerts tells `reader`.
async fn insights(w: &World, kind: &str, reader: &HeaderMap) -> TestResult<Value> {
    let page = format!("/ai-activity/{kind}/insights");
    let (status, body) = w.post(&page, reader, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

/// The `field` of each item of `list`, in its order.
fn each<'a>(list: &'a Value, field: &str) -> Vec<&'a str> {
    let items = list.as_array().into_iter().flatten();
    items.filter_map(|item| item[field].as_str()).collect()
}

/// The recurring problem titled `title`.
fn problem<'a>(insights: &'a Value, title: &str) -> TestResult<&'a Value> {
    let problems = insights["problems"].as_array().into_iter().flatten();
    let mut problems = problems.filter(|problem| problem["title"] == title);
    Ok(problems.next().ok_or("no such problem")?)
}

/// AI Insights names the monitors and the services that its reader may read, and none that they
/// may not: those are in no problem and in no list, neither by name nor by id. The problems are
/// the same for everybody who reads the incidents, and what is told about one finds it.
#[tokio::test]
async fn monitors_and_services_are_named_to_those_who_may_read_them() -> TestResult {
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let shop = w.label("Shop").await?;
    let checkout = watched(&w, "Checkout", Some(shop)).await?;
    let payroll = watched(&w, "Payroll", None).await?;
    raise(&w, "The shop is slow", &checkout).await?;
    raise(&w, "Salaries are late", &payroll).await?;
    let owner = w.owner().await?;
    let of_shop =
        |permission: &str| UserPermission::allow(permission).with_labels([shop.to_string()]);
    let shop_team = w
        .person(vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("ReadAlert"),
            of_shop("ReadProjectMonitor"),
            of_shop("ReadService"),
        ])
        .await?;
    let responder = w
        .person(vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("ReadAlert"),
        ])
        .await?;

    let every: (&[&str], &[&str]) = (
        &["Checkout probe", "Payroll probe"],
        &["Checkout service", "Payroll service"],
    );
    let of_the_shop: (&[&str], &[&str]) = (&["Checkout probe"], &["Checkout service"]);
    for kind in KINDS {
        for (reader, (monitors, services)) in [
            (&owner, every),
            (&shop_team, of_the_shop),
            (&responder, (&[][..], &[][..])),
        ] {
            let told = insights(&w, kind, reader).await?;
            assert_eq!(each(&told["monitors"], "name"), monitors, "{told}");
            assert_eq!(each(&told["services"], "name"), services, "{told}");
            for (title, named, watched) in [
                ("The shop is slow", "Checkout", &checkout),
                ("Salaries are late", "Payroll", &payroll),
            ] {
                let problem = problem(&told, title)?;
                assert_eq!(problem["occurrenceCount"], 3, "{told}");
                let name = format!("{named} probe");
                let is_named = monitors.contains(&name.as_str());
                let names: &[&str] = if is_named { &[&name] } else { &[] };
                assert_eq!(each(&problem["monitors"], "name"), names, "{told}");
                let ids = [watched.monitor, watched.service].map(|id| id.to_string());
                let text = told.to_string();
                assert_eq!(text.contains(named), is_named, "{text}");
                assert_eq!(text.contains(&ids[0]), is_named, "{text}");
                assert_eq!(text.contains(&ids[1]), is_named, "{text}");
                let insight = those_about(&told, problem);
                assert_eq!(insight, 1, "{told}");
            }
        }
    }
    Ok(())
}

/// How many insights of the page are about `problem`, by its key.
fn those_about(insights: &Value, problem: &Value) -> usize {
    let items = insights["insights"].as_array().into_iter().flatten();
    items
        .filter(|insight| insight["problemKey"] == problem["key"])
        .count()
}

/// A role limited to what its holder owns is named their own monitors and services, and told the
/// open findings that AI Insights lists for them: those about a service of theirs, and those about
/// no service. Whoever may read no finding is told of none.
#[tokio::test]
async fn a_role_limited_to_what_its_holder_owns_is_told_of_that() -> TestResult {
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let checkout = watched(&w, "Checkout", None).await?;
    let payroll = watched(&w, "Payroll", None).await?;
    raise(&w, "The shop is slow", &checkout).await?;
    raise(&w, "Salaries are late", &payroll).await?;
    let ada = Uuid::new_v4();
    let reads_all = ["ReadProjectIncident", "ReadAlert"].map(UserPermission::allow);
    let mut permissions = reads_all.to_vec();
    let responder = w.person(permissions.clone()).await?;
    permissions.push(UserPermission::allow("ProjectMember").with_scope(PermissionScope::Owned));
    let owns_checkout = w.person_with_id(ada, permissions).await?;
    let owner = w.owner().await?;

    let project = w.project;
    let mut sql = format!(
        r#"INSERT INTO "MonitorOwnerUser" ("version", "projectId", "userId", "monitorId")
           VALUES (1, '{project}', '{ada}', '{}');
           INSERT INTO "ServiceOwnerUser" ("version", "projectId", "userId", "serviceId")
           VALUES (1, '{project}', '{ada}', '{}');"#,
        checkout.monitor, checkout.service,
    );
    let services = [None, Some(checkout.service), Some(payroll.service)];
    let closed = ("Checkout is as fast as before", "Resolved");
    let findings = OPEN_FINDINGS
        .into_iter()
        .zip(services)
        .chain([(closed, Some(checkout.service))]);
    for (hours, ((title, status), service)) in (1..).zip(findings) {
        let (id, seen) = (Uuid::new_v4(), ago(Duration::hours(hours)));
        let title = title.replace('\'', "''");
        let service = service.map_or_else(|| "NULL".to_string(), |id| format!("'{id}'"));
        sql.push_str(&format!(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "fingerprint", "title",
                   "detailMarkdown", "insightType", "severity", "status", "occurrenceCount",
                   "firstSeenAt", "lastSeenAt", "telemetryServiceId")
               VALUES ('{id}', 1, '{project}', '{id}', '{title}', 'p99 rose', 'LatencyRegression',
                   'High', '{status}', 4, '{seen}', '{seen}', {service});"#
        ));
    }
    run_sql(&w.pool, sql).await?;

    let every = OPEN_FINDINGS.map(|(title, _)| title);
    for kind in KINDS {
        let told = insights(&w, kind, &owns_checkout).await?;
        assert_eq!(
            each(&told["monitors"], "name"),
            ["Checkout probe"],
            "{told}"
        );
        assert_eq!(
            each(&told["services"], "name"),
            ["Checkout service"],
            "{told}"
        );
        let findings = &told["preventiveInsights"];
        assert_eq!(each(findings, "title"), every[..2], "{told}");
        assert_eq!(findings[1]["status"], "Detected", "{told}");
        assert_eq!(findings[1]["severity"], "High", "{told}");
        assert_eq!(findings[1]["occurrenceCount"], 4, "{told}");
        assert!(!told.to_string().contains("Payroll"), "{told}");

        let told = insights(&w, kind, &owner).await?;
        assert_eq!(each(&told["preventiveInsights"], "title"), every, "{told}");
        let told = insights(&w, kind, &responder).await?;
        assert_eq!(told["preventiveInsights"], json!([]), "{told}");
    }
    Ok(())
}

/// AI Results counts the pages that OneUptime AI held for the on-call policies its reader may
/// read, and opens those alone. On a plan without on-call it has neither these nor the fix pull
/// requests, and says so instead of counting none.
#[tokio::test]
async fn held_pages_are_counted_for_the_policies_that_the_reader_may_read() -> TestResult {
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let shop = w.label("Shop").await?;
    let incident = w.incident("The shop is slow", None).await?;
    w.fix_pull_request(Some(incident), "Add an index").await?;
    let (project, mut held) = (w.project, Vec::new());
    for hours in [2, 1] {
        let [policy, page] = [(); 2].map(|()| Uuid::new_v4());
        let at = ago(Duration::hours(hours));
        let sql = format!(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{policy}', 1, '{project}', 'Policy {hours}', '{policy}');
               INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                   "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
                   "userNotificationEventType", "aiHoldOutcome", "createdAt")
               VALUES ('{page}', 1, '{project}', '{policy}', '{incident}', 'Executed',
                   'Resolved while held', 'Incident Created', 'Resolved by AI', '{at}');"#
        );
        run_sql(&w.pool, sql).await?;
        held.push((policy, page.to_string()));
    }
    let [(shops, shops_page), (_, other_page)] = &held[..] else {
        return Err("two policies".into());
    };
    let labelled = format!(
        r#"INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId")
           VALUES ('{shops}', '{shop}');"#
    );
    run_sql(&w.pool, labelled).await?;
    let owner = w.owner().await?;
    let shop_team = w
        .person(vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("OnCallViewer").with_labels([shop.to_string()]),
        ])
        .await?;

    let pages = json!({ "part": "pages", "outcome": "resolvedByAi" });
    for (reader, theirs) in [
        (&owner, vec![other_page.clone(), shops_page.clone()]),
        (&shop_team, vec![shops_page.clone()]),
    ] {
        let results = w.outcomes(reader).await?;
        assert_eq!(results["pages"]["resolvedByAi"], theirs.len(), "{results}");
        let (status, body) = w.records(reader, pages.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(ids_of(&body["records"]), theirs, "{body}");
    }

    w.resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let results = w.outcomes(&owner).await?;
    assert_eq!(results["pages"], Value::Null, "{results}");
    assert_eq!(results["pullRequestFixes"], Value::Null, "{results}");
    assert_eq!(results["rootCauses"]["completed"], 0, "{results}");
    let pull_requests = json!({ "part": "pullRequestFixes", "outcome": "verified" });
    for ask in [pages, pull_requests] {
        let (status, body) = w.records(&owner, ask).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["message"], CANNOT_READ);
    }
    Ok(())
}

/// Marks `rows` of `table` as carrying `incident`: what they say was written with it in view.
async fn carry(w: &World, table: &str, rows: &str, incident: Uuid) -> TestResult {
    let sql = format!(
        r#"UPDATE "{table}" SET "carriedIncidentIds" = '["{incident}"]'::jsonb WHERE {rows};"#
    );
    run_sql(&w.pool, sql).await
}

/// A fix task that read a private incident is listed and counted for those alone who see that
/// incident, and so is its pull request: AI Results counts a pull request by what its reader may
/// read of it, whatever they may read of its task.
#[tokio::test]
async fn a_fix_that_read_a_private_incident_is_told_to_those_who_see_it() -> TestResult {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
    let (_database, w) = ou_testkit::or_skip!(world_with(hooks).await?);
    let public = w.incident("Checkout is down", None).await?;
    let private = w.incident("Card numbers were copied", None).await?;
    let hide = format!(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = '{private}';"#);
    run_sql(&w.pool, hide).await?;
    let hole = w.fix_pull_request(Some(public), "Close the hole").await?;
    carry(&w, "AIRun", "TRUE", private).await?;
    let timeout = w.fix_pull_request(Some(public), "Add a timeout").await?;
    let this_one = |id: Uuid| format!(r#""_id" = '{id}'"#);
    carry(&w, "AIAgentTaskPullRequest", &this_one(hole), private).await?;
    let member = w
        .person(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let owner = w.owner().await?;

    let verified = json!({ "part": "pullRequestFixes", "outcome": "verified" });
    let mut both = vec![hole.to_string(), timeout.to_string()];
    both.sort();
    for (reader, theirs) in [(&owner, both), (&member, vec![timeout.to_string()])] {
        let (status, logs) = w
            .post("/ai-activity/incident/logs", reader, json!({}))
            .await?;
        assert_eq!(status, StatusCode::OK, "{logs}");
        assert_eq!(
            each(&logs["entries"], "kind"),
            vec!["FixTask"; theirs.len()]
        );
        let told = insights(&w, "incident", reader).await?;
        assert_eq!(told["totals"]["fixTasks"], theirs.len(), "{told}");
        let results = w.outcomes(reader).await?;
        assert_eq!(results["pullRequestFixes"]["verified"], theirs.len());
        let (status, body) = w.records(reader, verified.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(ids_of(&body["records"]), theirs, "{body}");
    }

    // The pull request itself read it too, its task did not: the task does not stand for it.
    carry(&w, "AIAgentTaskPullRequest", &this_one(timeout), private).await?;
    let results = w.outcomes(&member).await?;
    assert_eq!(results["pullRequestFixes"]["verified"], 0, "{results}");
    let (_, body) = w.records(&member, verified).await?;
    assert_eq!(body["records"], json!([]), "{body}");
    Ok(())
}
