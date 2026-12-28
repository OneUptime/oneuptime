//! `find_dashboard_page` on PostgreSQL, as Ask AI runs it for whoever asks (#16992): a "how do
//! I...?" about one record ends at that record's own page, only for somebody who may open the
//! record, and never at a page of a product that is switched off on the server.

use std::collections::HashMap;
use std::sync::Arc;

use ou_ai::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use ou_ai::toolbox::ProjectScopedToolExecutor;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type Failure = Box<dyn std::error::Error>;
type TestResult = Result<(), Failure>;

const CANNOT_OPEN: &str = "The person cannot open a status page with that ID. End the answer without a page of it, and say nothing of whether it exists. To send them to a page of the project instead, call again without recordType and recordId.";

fn service(pool: &PgPool, rbac: RbacEngine) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            rbac,
            ..PgServiceConfig::default()
        },
    ))
}

/// Somebody signed in to `project` with `permissions`.
fn person(project: Uuid, permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(Uuid::new_v4(), Some(project));
    props.user_tenant_access_permission = HashMap::from([(
        project.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    )]);
    props
}

fn owner(project: Uuid) -> InteractionProps {
    person(project, vec![UserPermission::allow("ProjectOwner")])
}

/// A project with a status page and an incident.
struct Shop {
    pool: PgPool,
    project: Uuid,
    status_page: Uuid,
    incident: Uuid,
    label: Uuid,
}

impl Shop {
    async fn open(pool: &PgPool) -> Result<Self, Failure> {
        let id = |sql: &'static str| sqlx::query_scalar::<_, Uuid>(sql);
        let project: Uuid = id(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Shop', $1) RETURNING "_id""#,
        )
        .bind(format!("shop-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await?;
        let status_page: Uuid = id(
            r#"INSERT INTO "StatusPage" (version, "projectId", name, slug) VALUES (1, $1, 'Acme Status', $2) RETURNING "_id""#,
        )
        .bind(project)
        .bind(format!("acme-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await?;
        let label: Uuid = id(
            r##"INSERT INTO "Label" (version, "projectId", name, slug, color) VALUES (1, $1, 'public', 'public', '#000000') RETURNING "_id""##,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        let state: Uuid = id(
            r##"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order") VALUES (1, $1, 'Open', 'open', '#ff0000', 1) RETURNING "_id""##,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        let severity: Uuid = id(
            r##"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order") VALUES (1, $1, 'Critical', 'critical', '#ff0000', 1) RETURNING "_id""##,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        let incident: Uuid = id(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, 'Checkout down', 'checkout-down-' || $1::text, 42, 'INC-42', $2, $3) RETURNING "_id""#,
        )
        .bind(project)
        .bind(state)
        .bind(severity)
        .fetch_one(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            project,
            status_page,
            incident,
            label,
        })
    }

    /// What Ask AI finds when it looks for a page for `viewer`, on a server run as `service`.
    async fn found(
        &self,
        service: &Arc<PgService>,
        viewer: &InteractionProps,
        arguments: Value,
    ) -> Result<ToolExecutionOutcome, Failure> {
        let tools = ProjectScopedToolExecutor::new(self.pool.clone(), None)
            .for_viewer(Arc::clone(service), viewer.clone(), self.project)
            .ok_or("no tools for somebody signed in")?;
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        let found = tools
            .execute_observability_tool(
                &self.project.to_string(),
                "find_dashboard_page",
                &arguments,
            )
            .await?;
        assert!(found.success, "{:?}", found.error_message);
        // An address the model could write down is never handed to it.
        assert!(!found.text.contains("/dashboard/"), "{}", found.text);
        Ok(found)
    }

    /// What it is told of it.
    async fn find(
        &self,
        service: &Arc<PgService>,
        viewer: &InteractionProps,
        arguments: Value,
    ) -> Result<String, Failure> {
        Ok(self.found(service, viewer, arguments).await?.text)
    }

    /// The status page's Custom Domains, for `viewer`.
    async fn custom_domains(&self, viewer: &InteractionProps) -> Result<String, Failure> {
        let arguments = json!({
            "query": "Custom Domains", "recordType": "status-pages", "recordId": self.status_page,
        });
        self.find(
            &service(&self.pool, RbacEngine::default()),
            viewer,
            arguments,
        )
        .await
    }
}

#[tokio::test]
async fn a_how_do_i_about_one_record_ends_at_that_records_own_page() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(&pool).await?;
    let service = service(&pool, RbacEngine::default());
    let owner = owner(shop.project);

    let found: Value = serde_json::from_str(&shop.custom_domains(&owner).await?)?;
    assert_eq!(
        found["citationOpens"],
        r#"Status Page "Acme Status" > Branding > Custom Domains"#
    );
    assert_eq!(
        found["record"],
        json!({ "kind": "status-pages", "name": "Acme Status" })
    );
    assert_eq!(
        found["pages"][0],
        json!({ "title": "Custom Domains", "section": "Branding" })
    );

    // An incident is named as its page heads it: by its number, then its title.
    let postmortem = json!({
        "query": "Postmortem", "recordType": "incidents", "recordId": shop.incident,
    });
    let outcome = shop.found(&service, &owner, postmortem).await?;
    let found: Value = serde_json::from_str(&outcome.text)?;
    assert_eq!(
        found["citationOpens"],
        r#"Incident "INC-42 Checkout down" > Investigation > Postmortem"#
    );
    // The button of the answer opens it.
    let button = outcome.details.ok_or("no button")?;
    assert_eq!(button.label, "Page: Incident > Investigation > Postmortem");
    assert_eq!(
        button.target,
        Some(json!({
            "type": "DashboardPage",
            "params": {
                "path": "/dashboard/:projectId/incidents/:id/postmortem",
                "title": "Postmortem",
                "recordId": shop.incident,
                "recordTitle": "INC-42 Checkout down",
            },
        }))
    );

    // Without a record, the page of the project; its button is drawn by a key of its own where
    // the title is made from a template.
    let import = shop
        .found(
            &service,
            &owner,
            json!({ "query": "Import from PagerDuty" }),
        )
        .await?;
    let target = import.details.and_then(|details| details.target);
    assert_eq!(
        target,
        Some(json!({
            "type": "DashboardPage",
            "params": {
                "path": "/dashboard/:projectId/settings/import?from=search&tool=PagerDuty",
                "title": "Import from PagerDuty",
                "titleKey": "Import from {{tool}}",
                "titleValues": r#"{"tool":"PagerDuty"}"#,
            },
        }))
    );
    let found = shop
        .find(&service, &owner, json!({ "query": "Notification Methods" }))
        .await?;
    let found: Value = serde_json::from_str(&found)?;
    assert_eq!(
        found["citationOpens"],
        "User Settings > Alerts & Notifications > Notification Methods"
    );
    assert_eq!(
        found["pages"][0]["where"],
        "User Settings > Alerts & Notifications"
    );
    Ok(())
}

#[tokio::test]
async fn nothing_is_said_of_a_record_the_person_may_not_open() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(&pool).await?;
    let elsewhere = Shop::open(&pool).await?;

    // Somebody whose role reads no status page.
    let reads_telemetry = || UserPermission::allow("TelemetryViewer");
    let without = person(shop.project, vec![reads_telemetry()]);
    assert_eq!(shop.custom_domains(&without).await?, CANNOT_OPEN);

    // Somebody limited to a label the page does not have, until it has it.
    let labelled =
        UserPermission::allow("ReadProjectStatusPage").with_labels([shop.label.to_string()]);
    let limited = person(shop.project, vec![reads_telemetry(), labelled]);
    assert_eq!(shop.custom_domains(&limited).await?, CANNOT_OPEN);
    sqlx::query(r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#)
        .bind(shop.status_page)
        .bind(shop.label)
        .execute(&pool)
        .await?;
    assert!(shop
        .custom_domains(&limited)
        .await?
        .contains("Custom Domains"));

    // A page of another project, for somebody who owns this one.
    let theirs = json!({
        "query": "Custom Domains", "recordType": "status-pages",
        "recordId": elsewhere.status_page,
    });
    let service = service(&pool, RbacEngine::default());
    let found = shop.find(&service, &owner(shop.project), theirs).await?;
    assert_eq!(found, CANNOT_OPEN);

    // Nobody asked: a run of OneUptime's own opens no page for anybody.
    let mut nobody = InteractionProps::root();
    nobody.tenant_id = Some(shop.project.to_string());
    assert_eq!(shop.custom_domains(&nobody).await?, CANNOT_OPEN);

    // What it takes to ask for a record's page is said, and nothing is looked up.
    let owner = owner(shop.project);
    let found = shop
        .find(
            &service,
            &owner,
            json!({ "query": "Owners", "recordType": "Incident", "recordId": shop.incident }),
        )
        .await?;
    assert!(
        found.starts_with("Error: recordType must be one of status-pages, monitors, incidents, "),
        "{found}"
    );
    let found = shop
        .find(
            &service,
            &owner,
            json!({ "query": "Owners", "recordType": "incidents", "recordId": "INC-42" }),
        )
        .await?;
    assert!(
        found.starts_with("Error: recordId must be the record's ID"),
        "{found}"
    );
    Ok(())
}

#[tokio::test]
async fn no_page_of_a_product_that_is_switched_off_is_offered() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(&pool).await?;
    let owner = owner(shop.project);
    let all_on = service(&pool, RbacEngine::default());
    let monitors_only = service(
        &pool,
        RbacEngine::default().with_server_products(ServerProducts::new(
            Arc::clone(&all_on),
            "monitors",
            false,
        )),
    );

    let domains = json!({
        "query": "Custom Domains", "recordType": "status-pages", "recordId": shop.status_page,
    });
    let found = shop.find(&monitors_only, &owner, domains).await?;
    assert!(
        found.starts_with(r#""Status Page "Acme Status" > Custom Domains" is a page of a product this server has switched off: Status Pages is switched off on this server."#),
        "{found}"
    );
    let create = json!({ "query": "Create Status Page" });
    let found = shop.find(&monitors_only, &owner, create.clone()).await?;
    assert!(
        found.contains("is a page of a product this server has switched off"),
        "{found}"
    );
    let found = shop.find(&all_on, &owner, create).await?;
    assert!(
        found.contains(r#""citationOpens":"Status Pages > Create Status Page""#),
        "{found}"
    );

    // The pages about paying are offered only where OneUptime is billed.
    let invoices = json!({ "query": "Invoices" });
    let found = shop.find(&all_on, &owner, invoices.clone()).await?;
    assert!(
        !found.contains("Billing and Invoices > Invoices"),
        "{found}"
    );
    let billed = service(&pool, RbacEngine::default().with_billing_enabled(true));
    let found = shop.find(&billed, &owner, invoices).await?;
    assert!(found.contains("Billing and Invoices > Invoices"), "{found}");
    Ok(())
}

#[tokio::test]
async fn record_pages_resolve_each_supported_record_kind_with_viewer_rbac() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(&pool).await?;
    let svc = service(&pool, RbacEngine::default());
    let owner = owner(shop.project);

    // Seed real rows across supported record kinds so table_of_kind hits every table in Postgres.
    let monitor_status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Operational', 'operational', '#22c55e', TRUE, 1) RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'API Monitor', 'api-monitor', 'API', $2) RETURNING "_id""#,
    )
    .bind(shop.project)
    .bind(monitor_status_id)
    .fetch_one(&pool)
    .await?;
    let service_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, 'Payments Service', 'payments-service') RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;
    let team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Platform Team', 'platform-team') RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;
    let workflow_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Workflow" (version, "projectId", name, slug, "isEnabled")
           VALUES (1, $1, 'Escalate P1', 'escalate-p1', TRUE) RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;
    let runbook_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
           VALUES (1, $1, 'Restart API', 'restart-api', TRUE, '[]'::jsonb) RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;
    let on_call_policy_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug)
           VALUES (1, $1, 'Primary On-Call', 'primary-on-call') RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;
    let on_call_schedule_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (version, "projectId", name, slug)
           VALUES (1, $1, 'Weekly Rotation', 'weekly-rotation') RETURNING "_id""#,
    )
    .bind(shop.project)
    .fetch_one(&pool)
    .await?;

    for (kind, id, query, expected_name) in [
        ("monitors", monitor_id, "Overview", "API Monitor"),
        ("services", service_id, "Overview", "Payments Service"),
        ("teams", team_id, "Members", "Platform Team"),
        ("workflows", workflow_id, "Builder", "Escalate P1"),
        ("runbooks", runbook_id, "Overview", "Restart API"),
        (
            "on-call-policies",
            on_call_policy_id,
            "Escalation",
            "Primary On-Call",
        ),
        (
            "on-call-schedules",
            on_call_schedule_id,
            "Layers",
            "Weekly Rotation",
        ),
    ] {
        let out = shop
            .find(
                &svc,
                &owner,
                json!({ "query": query, "recordType": kind, "recordId": id }),
            )
            .await?;
        assert!(
            out.contains(expected_name),
            "kind={kind} expected {expected_name} in {out}"
        );
    }

    // Remaining record kinds (missing row -> clean refusal without crashing, verifying every table_of_kind arm).
    for kind in [
        "alerts",
        "incoming-call-policies",
        "scheduled-maintenance",
        "dashboards",
        "slos",
        "forms",
    ] {
        let out = shop
            .find(
                &svc,
                &owner,
                json!({ "query": "Overview", "recordType": kind, "recordId": Uuid::new_v4() }),
            )
            .await?;
        assert!(
            out.contains("cannot open") || out.contains("not"),
            "kind={kind} unexpected output: {out}"
        );
    }
    let bad_kind_out = shop
        .find(
            &svc,
            &owner,
            json!({ "query": "Overview", "recordType": "not-a-real-kind", "recordId": Uuid::new_v4() }),
        )
        .await?;
    assert!(
        bad_kind_out.contains("recordType must be one of"),
        "unexpected output for invalid kind: {bad_kind_out}"
    );
    Ok(())
}
