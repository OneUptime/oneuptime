//! Run now on a rule (`POST /api/rule-run/{ruleType}/{ruleId}/run`), through the router, with the
//! engines the server runs rules with, over the records of a PostgreSQL database: which records
//! a pass changes, what it says of it, whose the changes are, and what it refuses - for the label,
//! owner and privacy rules of incidents, for the rules that keep a status page's and an SLO's
//! monitors in step, and for the label and owner rules of the other resources.
use crate::common;
use crate::common::{member_headers, send_json, user_headers, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::rule_run::{
    rule_of, run_pass, run_sync_pass, sync_rule_of, RuleRunPass, SyncRuleRun, RECORDS_PER_PASS,
};
use ou_domain_platform::rule_run::{RuleRunRefusal, RuleRunRequest, RuleRuns};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_model_hooks::monitor_rules::slos::SloMonitors;
use ou_model_hooks::resource_rules::{resource_rule_of, run_resource_pass, ResourceRulePass};
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The engines over `pool`, as the server hands them to the route (`ou_app::rule_runs`).
struct Engines {
    pool: PgPool,
    service: PgService,
    slos: SloMonitors,
    dashboard_url: DashboardUrl,
}

#[async_trait]
impl RuleRuns for Engines {
    fn runs(&self, rule_type: &str) -> bool {
        rule_of(rule_type).is_some()
            || sync_rule_of(rule_type).is_some()
            || resource_rule_of(rule_type).is_some()
    }

    async fn run_pass(&self, request: RuleRunRequest) -> Result<Value, RuleRunRefusal> {
        let refusal = |code, message| RuleRunRefusal { code, message };
        if let Some(sync) = sync_rule_of(&request.rule_type) {
            let run = SyncRuleRun {
                sync,
                rule_id: request.rule_id,
                project_id: request.project_id,
                props: request.props,
            };
            let done = run_sync_pass(&self.pool, &self.service, &self.slos, &run).await;
            return done
                .map(|done| json!(done))
                .map_err(|error| refusal(error.exception_code(), error.to_string()));
        }
        if let Some((kind, action)) = resource_rule_of(&request.rule_type) {
            let pass = ResourceRulePass {
                kind,
                action,
                rule_id: request.rule_id,
                project_id: request.project_id,
                cursor: request.cursor,
                notify_owners: request.notify_owners,
                props: request.props,
            };
            let done = run_resource_pass(&self.pool, &self.service, &self.dashboard_url, &pass);
            return done
                .await
                .map(|done| json!(done))
                .map_err(|error| refusal(error.exception_code(), error.to_string()));
        }
        let rule = rule_of(&request.rule_type)
            .ok_or_else(|| refusal(ExceptionCode::BadDataException, "no such rule".to_string()))?;
        let pass = RuleRunPass {
            rule,
            rule_id: request.rule_id,
            project_id: request.project_id,
            cursor: request.cursor,
            notify_owners: request.notify_owners,
            props: request.props,
        };
        let done = run_pass(&self.pool, &self.service, &pass).await;
        done.map(|done| json!(done))
            .map_err(|error| refusal(error.exception_code(), error.to_string()))
    }
}

/// A project with an incident state and severity, its owner, and the routes over it.
struct Project {
    pool: PgPool,
    store: Arc<TwinStore>,
    router: Router,
    id: String,
    owner: String,
    state: String,
    severity: String,
}

impl Project {
    async fn over(pool: PgPool) -> TestResult<Self> {
        let config = PlatformConfig::default();
        let store = TwinStore::over(pool.clone(), &config);
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        // The records' hooks, as the server's service has them: a status page resource's
        // order is the hook's to give.
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
        let service_config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let engines = Engines {
            pool: pool.clone(),
            service: PgService::new(executor, service_config),
            slos: SloMonitors::new(Some(pool.clone()), Default::default()),
            dashboard_url: DashboardUrl::default(),
        };
        let state = PlatformDomainState::with_components(
            config,
            Arc::clone(&store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_rule_runs(Arc::new(engines));
        let project = Self {
            pool,
            store,
            router: common::router(Arc::new(state)),
            id: Uuid::new_v4().to_string(),
            owner: Uuid::new_v4().to_string(),
            state: Uuid::new_v4().to_string(),
            severity: Uuid::new_v4().to_string(),
        };
        for (table, id) in [
            ("IncidentState", &project.state),
            ("IncidentSeverity", &project.severity),
        ] {
            let row = json!({ "_id": id, "projectId": project.id, "name": "Open", "color": "#000", "order": 1 });
            project.store.seed_row(table, row).await?;
        }
        Ok(project)
    }

    async fn seed(&self, table: &str, mut row: Value) -> TestResult<String> {
        let id = row
            .get("_id")
            .and_then(Value::as_str)
            .map_or_else(|| Uuid::new_v4().to_string(), str::to_string);
        row["_id"] = json!(id);
        row["projectId"] = json!(self.id);
        self.store.seed_row(table, row).await?;
        Ok(id)
    }

    /// Manual monitors named `names`, in that order.
    async fn monitors(&self, names: &[&str]) -> TestResult<Vec<String>> {
        let status = self
            .seed(
                "MonitorStatus",
                json!({ "name": "Operational", "color": "#22c55e", "priority": 1, "isOperationalState": true }),
            )
            .await?;
        let mut monitors = Vec::new();
        for name in names {
            let row =
                json!({ "name": name, "monitorType": "Manual", "currentMonitorStatusId": status });
            monitors.push(self.seed("Monitor", row).await?);
        }
        Ok(monitors)
    }

    async fn incident(&self, title: &str) -> TestResult<String> {
        let row = json!({
            "title": title, "currentIncidentStateId": self.state, "incidentSeverityId": self.severity,
        });
        self.seed("Incident", row).await
    }

    async fn link(&self, table: &str, row: Value) -> TestResult {
        self.store.seed_row(table, row).await
    }

    /// What the project's owner is answered.
    async fn run(
        &self,
        rule_type: &str,
        rule: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let headers = user_headers(&self.owner, &self.id);
        self.run_as(&headers, (rule_type, rule), body).await
    }

    async fn run_as(
        &self,
        headers: &[(&str, &str)],
        (rule_type, rule): (&str, &str),
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let uri = format!("/api/rule-run/{rule_type}/{rule}/run");
        let answer = send_json(&self.router, Method::POST, &uri, headers, &body).await?;
        Ok((answer.status, answer.json()?))
    }

    async fn labelled(&self) -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT l."incidentId"::text, l."labelId"::text FROM "IncidentLabel" l
               JOIN "Incident" i ON i."_id" = l."incidentId"
               ORDER BY i."title", l."labelId""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

fn refused(message: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "error": message }))
}

/// A label rule's run labels the incidents it matches, and running it again changes nothing.
#[tokio::test]
async fn a_label_rule_labels_the_incidents_before_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let label = project
        .seed("Label", json!({ "name": "Payments", "color": "#000000" }))
        .await?;
    let first = project.incident("A: checkout is slow").await?;
    let labelled = project.incident("B: checkout is down").await?;
    project.incident("C: search is down").await?;
    project
        .link(
            "IncidentLabel",
            json!({ "incidentId": labelled, "labelId": label }),
        )
        .await?;
    let rule = project
        .seed(
            "IncidentLabelRule",
            json!({ "name": "Checkout", "isEnabled": true, "incidentTitlePattern": "checkout" }),
        )
        .await?;
    project
        .link(
            "IncidentLabelRuleLabelToAdd",
            json!({ "incidentLabelRuleId": rule, "labelId": label }),
        )
        .await?;
    // Another rule of the project is not run with it.
    let other_label = project
        .seed("Label", json!({ "name": "All", "color": "#000000" }))
        .await?;
    let other_rule = project
        .seed(
            "IncidentLabelRule",
            json!({ "name": "All", "isEnabled": true }),
        )
        .await?;
    project
        .link(
            "IncidentLabelRuleLabelToAdd",
            json!({ "incidentLabelRuleId": other_rule, "labelId": other_label }),
        )
        .await?;

    let did = |updated: usize| {
        json!({
            "resourcesEvaluated": 3, "resourcesMatched": 2, "resourcesUpdated": updated,
            "itemsAdded": updated, "itemsRemoved": 0, "resourcesFailed": 0,
            "nextCursor": null, "ownersNotified": false,
        })
    };
    let both = vec![(first, label.clone()), (labelled, label)];
    let answer = project.run("IncidentLabelRule", &rule, json!({})).await?;
    assert_eq!(answer, (StatusCode::OK, did(1)));
    assert_eq!(project.labelled().await?, both);
    let again = project.run("IncidentLabelRule", &rule, json!({})).await?;
    assert_eq!(again, (StatusCode::OK, did(0)));
    assert_eq!(project.labelled().await?, both);
    Ok(())
}

/// The owners an owner rule's run adds are the project's people, added by whoever ran it, and told
/// only when they asked for that.
#[tokio::test]
async fn an_owner_rule_adds_its_owners_for_who_ran_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    for (user, email) in [(&project.owner, "owner@example.com")] {
        project
            .store
            .seed_row("User", json!({ "_id": user, "email": email }))
            .await?;
    }
    let team = project
        .seed("Team", json!({ "name": "SRE", "slug": "sre" }))
        .await?;
    project
        .seed(
            "TeamMember",
            json!({ "teamId": team, "userId": project.owner, "hasAcceptedInvitation": true }),
        )
        .await?;
    let incident = project.incident("Checkout is down").await?;
    let rule = project
        .seed(
            "IncidentOwnerRule",
            json!({ "name": "Everything", "isEnabled": true, "notifyOwners": true }),
        )
        .await?;
    let adds = |join: &'static str, column: &'static str, owner: &str| {
        let row = json!({ "incidentOwnerRuleId": rule, column: owner });
        project.link(join, row)
    };
    adds("IncidentOwnerRuleOwnerUser", "userId", &project.owner).await?;
    adds("IncidentOwnerRuleOwnerTeam", "teamId", &team).await?;

    let (status, answer) = project.run("IncidentOwnerRule", &rule, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["itemsAdded"], json!(2));
    assert_eq!(answer["ownersNotified"], json!(false));
    let owner: (String, bool, Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "userId"::text, "isOwnerNotified", "createdByUserId"::text, "createdByActorType"
           FROM "IncidentOwnerUser" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_one(&project.pool)
    .await?;
    // Nobody is to tell the owner: they count as told.
    assert_eq!(
        owner,
        (
            project.owner.clone(),
            true,
            Some(project.owner.clone()),
            Some("User".to_string())
        )
    );

    // A new incident, and a run that tells them.
    let next = project.incident("Search is down").await?;
    let tells = json!({ "notifyOwners": true });
    let (_, answer) = project.run("IncidentOwnerRule", &rule, tells).await?;
    assert_eq!(
        (&answer["resourcesUpdated"], &answer["ownersNotified"]),
        (&json!(1), &json!(true))
    );
    let is_told: bool = sqlx::query_scalar(
        r#"SELECT "isOwnerNotified" FROM "IncidentOwnerTeam" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&next)
    .fetch_one(&project.pool)
    .await?;
    assert!(!is_told);
    Ok(())
}

/// A project with more records than a pass evaluates is gone over a pass at a time, each record
/// once.
#[tokio::test]
async fn a_run_goes_on_where_the_pass_before_it_ended() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let count = i32::try_from(RECORDS_PER_PASS)? + 2;
    sqlx::query(
        r#"INSERT INTO "Incident" ("projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "version")
           SELECT $1::uuid, 'Checkout ' || n, 'checkout-' || n, $2::uuid, $3::uuid, NOW(), 1
           FROM generate_series(1, $4) AS n"#,
    )
    .bind(&project.id)
    .bind(&project.state)
    .bind(&project.severity)
    .bind(count)
    .execute(&project.pool)
    .await?;
    let label = project
        .seed("Label", json!({ "name": "Payments", "color": "#000000" }))
        .await?;
    let rule = project
        .seed(
            "IncidentLabelRule",
            json!({ "name": "All", "isEnabled": true }),
        )
        .await?;
    project
        .link(
            "IncidentLabelRuleLabelToAdd",
            json!({ "incidentLabelRuleId": rule, "labelId": label }),
        )
        .await?;

    let (_, first) = project.run("IncidentLabelRule", &rule, json!({})).await?;
    assert_eq!(first["resourcesUpdated"], json!(RECORDS_PER_PASS));
    let cursor = first["nextCursor"].as_str().ok_or("no cursor")?;
    let next = json!({ "cursor": cursor });
    let (_, second) = project.run("IncidentLabelRule", &rule, next).await?;
    assert_eq!(
        (&second["resourcesUpdated"], &second["nextCursor"]),
        (&json!(2), &Value::Null)
    );
    assert_eq!(project.labelled().await?.len(), RECORDS_PER_PASS + 2);
    Ok(())
}

/// A privacy rule's run makes the incidents it matches private, through their table as whoever
/// ran it, and says so in each one's feed; one private already is the rule applied already.
#[tokio::test]
async fn a_privacy_rule_makes_the_incidents_it_matches_private() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let made_private = project.incident("Payroll export failed").await?;
    let private_already = project.incident("Payroll is slow").await?;
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(&private_already)
        .execute(&project.pool)
        .await?;
    let public = project.incident("Search is down").await?;
    let rule = project
        .seed(
            "IncidentPrivacyRule",
            json!({ "name": "Payroll", "isEnabled": true, "incidentTitlePattern": "payroll" }),
        )
        .await?;
    // Another rule of the project is not run with it.
    project
        .seed(
            "IncidentPrivacyRule",
            json!({ "name": "Everything", "isEnabled": true }),
        )
        .await?;

    let did = |updated: usize| {
        json!({
            "resourcesEvaluated": 3, "resourcesMatched": 2, "resourcesUpdated": updated,
            "itemsAdded": updated, "itemsRemoved": 0, "resourcesFailed": 0,
            "nextCursor": null, "ownersNotified": false,
        })
    };
    let body = json!({ "notifyOwners": false });
    let answer = project
        .run("IncidentPrivacyRule", &rule, body.clone())
        .await?;
    assert_eq!(answer, (StatusCode::OK, did(1)));
    let private: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT "_id"::text, COALESCE("isPrivate", FALSE) FROM "Incident" ORDER BY "title""#,
    )
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(
        private,
        vec![
            (made_private.clone(), true),
            (private_already.clone(), true),
            (public.clone(), false),
        ]
    );
    let feed: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "incidentId"::text, "incidentFeedEventType", "feedInfoInMarkdown", "userId"::text
           FROM "IncidentFeed" WHERE "incidentFeedEventType" = 'PrivacyRuleExecuted'"#,
    )
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(
        feed,
        vec![(
            made_private,
            "PrivacyRuleExecuted".to_string(),
            "🔒 **Incident Privacy Rule executed:** **Payroll**\n\nIncident has been marked **private** — visible only to its owners, Project Admins, and Project Owners.".to_string(),
            Some(project.owner.clone()),
        )]
    );
    // Run again: nothing left to make private.
    let again = project.run("IncidentPrivacyRule", &rule, body).await?;
    assert_eq!(again, (StatusCode::OK, did(0)));
    Ok(())
}

/// A status page monitor rule's run puts the monitors it matches on its page, and is one pass.
#[tokio::test]
async fn a_status_page_monitor_rule_syncs_its_page() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let page = project
        .seed("StatusPage", json!({ "name": "Public" }))
        .await?;
    let monitors = project.monitors(&["Checkout API", "Search"]).await?;
    let checkout = monitors.first().cloned().ok_or("a monitor")?;
    let rule = project
        .seed(
            "StatusPageMonitorRule",
            json!({ "name": "Checkout", "isEnabled": true, "statusPageId": page, "monitorNamePattern": "checkout" }),
        )
        .await?;

    let (status, answer) = project
        .run(
            "StatusPageMonitorRule",
            &rule,
            json!({ "notifyOwners": false }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({
            "resourcesEvaluated": 0, "resourcesMatched": 0, "resourcesUpdated": 0,
            "itemsAdded": 1, "itemsRemoved": 0, "resourcesFailed": 0,
            "nextCursor": null, "ownersNotified": false,
        })
    );
    let shown: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "monitorId"::text, "statusPageMonitorRuleId"::text FROM "StatusPageResource"
           WHERE "statusPageId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&page)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(shown, vec![(checkout, Some(rule.clone()))]);
    // Run again: the page is as the rule wants it.
    let (_, again) = project
        .run("StatusPageMonitorRule", &rule, json!({}))
        .await?;
    assert_eq!(again["itemsAdded"], json!(0));

    // Turned off, it is not run.
    sqlx::query(r#"UPDATE "StatusPageMonitorRule" SET "isEnabled" = FALSE WHERE "_id" = $1::uuid"#)
        .bind(&rule)
        .execute(&project.pool)
        .await?;
    let answer = project
        .run("StatusPageMonitorRule", &rule, json!({}))
        .await?;
    assert_eq!(
        answer,
        refused("This rule is disabled. Enable it before running it.")
    );
    Ok(())
}

/// An SLO monitor rule's run syncs its SLO's monitors, which its rules decide together.
#[tokio::test]
async fn an_slo_monitor_rule_syncs_its_slos_monitors() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let slo = project
        .seed(
            "ServiceLevelObjective",
            json!({ "name": "Checkout availability", "targetPercentage": 99.9 }),
        )
        .await?;
    let monitors = project.monitors(&["Checkout API", "Search"]).await?;
    let checkout = monitors.first().cloned().ok_or("a monitor")?;
    let rule = project
        .seed(
            "ServiceLevelObjectiveMonitorRule",
            json!({ "name": "Checkout", "isEnabled": true, "serviceLevelObjectiveId": slo, "monitorNamePattern": "checkout" }),
        )
        .await?;

    let (status, answer) = project
        .run(
            "ServiceLevelObjectiveMonitorRule",
            &rule,
            json!({ "notifyOwners": false }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        (
            &answer["itemsAdded"],
            &answer["itemsRemoved"],
            &answer["nextCursor"]
        ),
        (&json!(1), &json!(0), &Value::Null)
    );
    let monitors: Vec<String> = sqlx::query_scalar(
        r#"SELECT "monitorId"::text FROM "ServiceLevelObjectiveMonitor"
           WHERE "serviceLevelObjectiveId" = $1::uuid"#,
    )
    .bind(&slo)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(monitors, vec![checkout]);

    // Another project's rule is not found.
    let elsewhere = Uuid::new_v4().to_string();
    project
        .store
        .seed_row(
            "ServiceLevelObjectiveMonitorRule",
            json!({ "_id": elsewhere, "projectId": Uuid::new_v4(), "name": "Theirs", "isEnabled": true, "serviceLevelObjectiveId": slo }),
        )
        .await?;
    let answer = project
        .run("ServiceLevelObjectiveMonitorRule", &elsewhere, json!({}))
        .await?;
    assert_eq!(answer, refused("Rule not found."));
    Ok(())
}

#[tokio::test]
async fn a_rule_that_cannot_run_says_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    project.incident("Checkout is down").await?;
    let off = project
        .seed(
            "IncidentLabelRule",
            json!({ "name": "Off", "isEnabled": false }),
        )
        .await?;
    let empty = project
        .seed(
            "IncidentLabelRule",
            json!({ "name": "Empty", "isEnabled": true }),
        )
        .await?;
    let nobody = project
        .seed(
            "IncidentOwnerRule",
            json!({ "name": "Nobody", "isEnabled": true }),
        )
        .await?;
    let elsewhere = Uuid::new_v4().to_string();
    project
        .store
        .seed_row(
            "IncidentLabelRule",
            json!({ "_id": elsewhere, "projectId": Uuid::new_v4(), "name": "Theirs", "isEnabled": true }),
        )
        .await?;
    for (rule_type, rule, body, message) in [
        (
            "IncidentLabelRule",
            off.as_str(),
            json!({}),
            "This rule is disabled. Enable it before running it.",
        ),
        (
            "IncidentLabelRule",
            &empty,
            json!({}),
            "This rule has no labels to add, so running it would do nothing.",
        ),
        (
            "IncidentOwnerRule",
            &nobody,
            json!({}),
            "This rule has no owners to add, so running it would do nothing.",
        ),
        (
            "IncidentLabelRule",
            &elsewhere,
            json!({}),
            "Rule not found.",
        ),
        (
            "IncidentLabelRule",
            "this-one",
            json!({}),
            "Invalid Rule ID.",
        ),
        (
            "IncidentLabelRule",
            &empty,
            json!({ "cursor": "next" }),
            "Invalid cursor.",
        ),
        (
            "IncidentOwnerRule",
            &nobody,
            json!({ "notifyOwners": "true" }),
            "notifyOwners must be a boolean (true or false).",
        ),
        // A rule of another kind is not one of this kind's.
        ("MonitorLabelRule", &empty, json!({}), "Rule not found."),
    ] {
        let answer = project.run(rule_type, rule, body).await?;
        assert_eq!(answer, refused(message), "{rule_type} {rule}");
    }
    // It changes incidents: who may not change them does not run it.
    let reader = Uuid::new_v4().to_string();
    let reader = member_headers(&reader, &project.id, "ReadProjectIncident");
    let (status, _) = project
        .run_as(&reader, ("IncidentLabelRule", &empty), json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(project.labelled().await?, Vec::new());
    Ok(())
}

/// The labels of `label` on the resources of `join`, by their `column`.
async fn labelled_with(
    pool: &PgPool,
    (join, column): (&str, &str),
    label: &str,
) -> TestResult<Vec<String>> {
    let sql = format!(r#"SELECT "{column}"::text FROM "{join}" WHERE "labelId" = $1::uuid"#);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(label)
        .fetch_all(pool)
        .await?)
}

/// What a pass of a resource rule that labels or adds owners did.
fn passed(evaluated: usize, matched: usize, updated: usize, added: usize) -> Value {
    json!({
        "resourcesEvaluated": evaluated, "resourcesMatched": matched, "resourcesUpdated": updated,
        "itemsAdded": added, "itemsRemoved": 0, "resourcesFailed": 0,
        "nextCursor": null, "ownersNotified": false,
    })
}

/// A host label rule's run labels the hosts it matches, says which rule did it in each one's
/// feed, and changes nothing when run again.
#[tokio::test]
async fn a_host_label_rule_labels_the_hosts_before_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let label = project
        .seed("Label", json!({ "name": "Web", "color": "#000000" }))
        .await?;
    let web = project
        .seed("Host", json!({ "name": "web1", "hostIdentifier": "web1" }))
        .await?;
    project
        .seed("Host", json!({ "name": "db1", "hostIdentifier": "db1" }))
        .await?;
    let rule = project
        .seed(
            "HostLabelRule",
            json!({ "name": "Web hosts", "isEnabled": true, "hostNamePattern": "^WEB" }),
        )
        .await?;
    project
        .link(
            "HostLabelRuleLabelToAdd",
            json!({ "hostLabelRuleId": rule, "labelId": label }),
        )
        .await?;

    let answer = project.run("HostLabelRule", &rule, json!({})).await?;
    assert_eq!(answer, (StatusCode::OK, passed(2, 1, 1, 1)));
    let hosts = labelled_with(&project.pool, ("HostLabel", "hostId"), &label).await?;
    assert_eq!(hosts, vec![web.clone()]);
    let feed: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "hostId"::text, "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor"
           FROM "HostFeed" WHERE "hostFeedEventType" = 'LabelRuleExecuted'"#,
    )
    .fetch_all(&project.pool)
    .await?;
    let [(host, info, more, color)] = feed.as_slice() else {
        return Err(format!("one feed item, not {feed:?}").into());
    };
    assert_eq!(host, &web);
    let link = format!("/{}/host/{web})", project.id);
    assert!(
        info.starts_with("🏷️ 1 label(s) were attached to [Host web1](")
            && info.ends_with(&format!("{link} by label rule.")),
        "{info}"
    );
    assert_eq!(
        more.as_deref(),
        Some("**Label rules that matched**: `Web hosts`")
    );
    assert_eq!(color.as_deref(), Some("#a855f7"));

    // Run again: the host has the label.
    let again = project.run("HostLabelRule", &rule, json!({})).await?;
    assert_eq!(again, (StatusCode::OK, passed(2, 1, 0, 0)));
    Ok(())
}

/// A monitor owner rule's run adds the people of the project and its teams the rule names,
/// skips one who is not a member, says both in the monitor's feed, and tells the owners only
/// when asked to.
#[tokio::test]
async fn a_monitor_owner_rule_adds_its_owners_and_says_whom_it_skipped() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let (ada, bob) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    for (user, name, email) in [
        (&ada, "Ada Lovelace", "ada@example.com"),
        (&bob, "Bob Stone", "bob@example.com"),
    ] {
        let row = json!({ "_id": user, "name": name, "email": email });
        project.store.seed_row("User", row).await?;
    }
    let team = project
        .seed("Team", json!({ "name": "SRE", "slug": "sre" }))
        .await?;
    // Ada is a member; Bob is not.
    project
        .seed(
            "TeamMember",
            json!({ "teamId": team, "userId": ada, "hasAcceptedInvitation": true }),
        )
        .await?;
    let monitors = project.monitors(&["Checkout API", "Search"]).await?;
    let checkout = monitors.first().cloned().ok_or("a monitor")?;
    let rule = project
        .seed(
            "MonitorOwnerRule",
            json!({ "name": "Checkout", "isEnabled": true, "monitorNamePattern": "checkout" }),
        )
        .await?;
    for (join, column, owner) in [
        ("MonitorOwnerRuleOwnerUser", "userId", &ada),
        ("MonitorOwnerRuleOwnerUser", "userId", &bob),
        ("MonitorOwnerRuleOwnerTeam", "teamId", &team),
    ] {
        let row = json!({ "monitorOwnerRuleId": rule, column: owner });
        project.link(join, row).await?;
    }

    let (status, answer) = project
        .run("MonitorOwnerRule", &rule, json!({ "notifyOwners": true }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let mut told = passed(2, 1, 1, 2);
    told["ownersNotified"] = json!(true);
    assert_eq!(answer, told);
    let owners: Vec<(String, bool, Option<String>)> = sqlx::query_as(
        r#"SELECT "userId"::text, "isOwnerNotified", "createdByUserId"::text FROM "MonitorOwnerUser"
           WHERE "monitorId" = $1::uuid
           UNION ALL
           SELECT "teamId"::text, "isOwnerNotified", "createdByUserId"::text FROM "MonitorOwnerTeam"
           WHERE "monitorId" = $1::uuid"#,
    )
    .bind(&checkout)
    .fetch_all(&project.pool)
    .await?;
    let by = Some(project.owner.clone());
    assert_eq!(
        owners,
        vec![(ada.clone(), false, by.clone()), (team.clone(), false, by)]
    );
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "MonitorFeed"
           WHERE "monitorId" = $1::uuid AND "monitorFeedEventType" = 'OwnerRuleExecuted'"#,
    )
    .bind(&checkout)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(
        feed,
        vec!["🛡️ **Monitor Owner Rule executed:** **Checkout**\n\nAssigned the following owners to the monitor:\n- 👤 Ada Lovelace\n- 👥 SRE\n\nDid not assign the following owner to the monitor:\n- 👤 Bob Stone, who is not a member of this project".to_string()]
    );

    // Run again: Bob still cannot be added, so the monitor could not be updated.
    let (_, again) = project.run("MonitorOwnerRule", &rule, json!({})).await?;
    assert_eq!(
        (
            &again["resourcesUpdated"],
            &again["resourcesFailed"],
            &again["ownersNotified"]
        ),
        (&json!(0), &json!(1), &json!(false))
    );
    Ok(())
}

/// A database's and a queue's label rules record the labels they add as the rule's own, which
/// does not keep them from being archived; a queue rule reads the queue's messaging system.
#[tokio::test]
async fn database_and_queue_label_rules_record_what_they_add() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let label = project
        .seed("Label", json!({ "name": "Prod", "color": "#000000" }))
        .await?;
    let database = project
        .seed(
            "DatabaseServer",
            json!({ "name": "orders", "databaseIdentifier": "pg-orders", "dbSystem": "postgresql" }),
        )
        .await?;
    let queue = project
        .seed(
            "MessageQueue",
            json!({ "name": "orders", "queueIdentifier": "q-orders", "messagingSystem": "sqs", "destinationName": "orders" }),
        )
        .await?;
    project
        .seed(
            "MessageQueue",
            json!({ "name": "events", "queueIdentifier": "q-events", "messagingSystem": "kafka", "destinationName": "events" }),
        )
        .await?;
    for (rules, join, column, matching) in [
        (
            "DatabaseServerLabelRule",
            "DatabaseServerLabelRuleLabelToAdd",
            "databaseServerLabelRuleId",
            json!({ "databaseServerNamePattern": "orders" }),
        ),
        (
            "MessageQueueLabelRule",
            "MessageQueueLabelRuleLabelToAdd",
            "messageQueueLabelRuleId",
            json!({ "messageQueueSystemPattern": "^Amazon SQS$" }),
        ),
    ] {
        let mut row = json!({ "name": "Prod", "isEnabled": true });
        row.as_object_mut()
            .ok_or("a rule")?
            .extend(matching.as_object().cloned().unwrap_or_default());
        let rule = project.seed(rules, row).await?;
        project
            .link(join, json!({ column: rule, "labelId": label }))
            .await?;
        let (status, answer) = project.run(rules, &rule, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{rules}: {answer}");
        assert_eq!(
            (&answer["resourcesMatched"], &answer["itemsAdded"]),
            (&json!(1), &json!(1)),
            "{rules}"
        );
    }
    assert_eq!(
        labelled_with(
            &project.pool,
            ("DatabaseServerLabel", "databaseServerId"),
            &label
        )
        .await?,
        vec![database.clone()]
    );
    assert_eq!(
        labelled_with(
            &project.pool,
            ("MessageQueueLabel", "messageQueueId"),
            &label
        )
        .await?,
        vec![queue.clone()]
    );
    for (table, id) in [("DatabaseServer", &database), ("MessageQueue", &queue)] {
        let sql = format!(
            r#"SELECT "automaticAssignments" -> 'labelIds' FROM "{table}" WHERE "_id" = $1::uuid"#
        );
        let assigned: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&project.pool)
            .await?;
        assert_eq!(assigned, Some(json!([label])), "{table}");
    }
    Ok(())
}

/// A cloud rule written for one product walks that product's rows only; an SLO's rule may name
/// its SLOs with a wildcard, and its feed names the rule in bold.
#[tokio::test]
async fn cloud_and_slo_label_rules_match_as_their_kinds_do() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let label = project
        .seed("Label", json!({ "name": "Prod", "color": "#000000" }))
        .await?;
    let bucket = project
        .seed(
            "CloudResource",
            json!({ "name": "logs", "resourceIdentifier": "arn:logs", "cloudResourceKind": "resource", "cloudTags": [{ "Key": "env", "Value": "prod" }] }),
        )
        .await?;
    project
        .seed(
            "CloudResource",
            json!({ "name": "web", "resourceIdentifier": "env:web", "cloudResourceKind": "environment", "cloudTags": { "env": "prod" } }),
        )
        .await?;
    let rule = project
        .seed(
            "CloudResourceLabelRule",
            json!({ "name": "Prod", "isEnabled": true, "cloudResourceKind": "resource", "cloudTagPattern": "^env=prod$" }),
        )
        .await?;
    project
        .link(
            "CloudResLabelRuleAddLabel",
            json!({ "cloudResourceLabelRuleId": rule, "labelId": label }),
        )
        .await?;
    // The environment is not walked: the rule is Cloud's.
    let answer = project
        .run("CloudResourceLabelRule", &rule, json!({}))
        .await?;
    assert_eq!(answer, (StatusCode::OK, passed(1, 1, 1, 1)));
    assert_eq!(
        labelled_with(
            &project.pool,
            ("CloudResourceLabel", "cloudResourceId"),
            &label
        )
        .await?,
        vec![bucket]
    );

    let slo = project
        .seed(
            "ServiceLevelObjective",
            json!({ "name": "checkout-availability", "targetPercentage": 99.9 }),
        )
        .await?;
    let rule = project
        .seed(
            "ServiceLevelObjectiveLabelRule",
            json!({ "name": "Checkout", "isEnabled": true, "serviceLevelObjectiveNamePattern": "checkout-*" }),
        )
        .await?;
    project
        .link(
            "ServiceLevelObjectiveLabelRuleLabelToAdd",
            json!({ "serviceLevelObjectiveLabelRuleId": rule, "labelId": label }),
        )
        .await?;
    let answer = project
        .run("ServiceLevelObjectiveLabelRule", &rule, json!({}))
        .await?;
    assert_eq!(answer, (StatusCode::OK, passed(1, 1, 1, 1)));
    let more: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "moreInformationInMarkdown" FROM "ServiceLevelObjectiveFeed"
           WHERE "serviceLevelObjectiveId" = $1::uuid
             AND "serviceLevelObjectiveFeedEventType" = 'LabelRuleExecuted'"#,
    )
    .bind(&slo)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(
        more,
        vec![Some(
            "**Label rules that matched**: **Checkout**".to_string()
        )]
    );
    Ok(())
}

/// A dashboard owner rule's run adds its team, with no feed to write; a rule that names a team
/// of another project adds nobody, and the run says it could not update the dashboard.
#[tokio::test]
async fn a_dashboard_owner_rule_adds_its_team() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(pool).await?;
    let dashboard = project
        .seed(
            "Dashboard",
            json!({ "name": "Checkout", "dashboardViewConfig": { "components": [] } }),
        )
        .await?;
    let team = project
        .seed("Team", json!({ "name": "SRE", "slug": "sre" }))
        .await?;
    let rule = project
        .seed(
            "DashboardOwnerRule",
            json!({ "name": "All", "isEnabled": true, "notifyOwners": false }),
        )
        .await?;
    project
        .link(
            "DashboardOwnerRuleOwnerTeam",
            json!({ "dashboardOwnerRuleId": rule, "teamId": team }),
        )
        .await?;
    let answer = project
        .run("DashboardOwnerRule", &rule, json!({ "notifyOwners": true }))
        .await?;
    // The rule says not to tell its owners.
    assert_eq!(answer, (StatusCode::OK, passed(1, 1, 1, 1)));
    let owners: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT "teamId"::text, "isOwnerNotified" FROM "DashboardOwnerTeam"
           WHERE "dashboardId" = $1::uuid"#,
    )
    .bind(&dashboard)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(owners, vec![(team, true)]);

    // Another project's team is not one of this project's teams.
    let theirs = Uuid::new_v4().to_string();
    let row =
        json!({ "_id": theirs, "projectId": Uuid::new_v4(), "name": "Theirs", "slug": "theirs" });
    project.store.seed_row("Team", row).await?;
    let rule = project
        .seed(
            "DashboardOwnerRule",
            json!({ "name": "Theirs", "isEnabled": true }),
        )
        .await?;
    project
        .link(
            "DashboardOwnerRuleOwnerTeam",
            json!({ "dashboardOwnerRuleId": rule, "teamId": theirs }),
        )
        .await?;
    let (_, answer) = project.run("DashboardOwnerRule", &rule, json!({})).await?;
    assert_eq!(
        (
            &answer["resourcesMatched"],
            &answer["resourcesUpdated"],
            &answer["resourcesFailed"]
        ),
        (&json!(1), &json!(0), &json!(1))
    );
    Ok(())
}
