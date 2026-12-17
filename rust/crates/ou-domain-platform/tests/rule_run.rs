//! Run now on a rule (`POST /api/rule-run/{ruleType}/{ruleId}/run`), through the router, with the
//! engines the server runs rules with, over the incidents of a PostgreSQL database: which records
//! a pass changes, what it says of it, whose the changes are, and what it refuses.

mod common;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::Router;
use common::{member_headers, send_json, user_headers, TestResult};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::rule_run::{rule_of, run_pass, RuleRunPass, RECORDS_PER_PASS};
use ou_domain_platform::rule_run::{RuleRunRefusal, RuleRunRequest, RuleRuns};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The engines over `pool`, as the server hands them to the route (`ou_app::rule_runs`).
struct Engines {
    pool: PgPool,
    service: PgService,
}

#[async_trait]
impl RuleRuns for Engines {
    fn runs(&self, rule_type: &str) -> bool {
        rule_of(rule_type).is_some()
    }

    async fn run_pass(&self, request: RuleRunRequest) -> Result<Value, RuleRunRefusal> {
        let refusal = |code, message| RuleRunRefusal { code, message };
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
        let engines = Engines {
            pool: pool.clone(),
            service: PgService::new(executor, PgServiceConfig::default()),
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
        // No engine runs it: nothing says that it ran.
        (
            "MonitorLabelRule",
            &empty,
            json!({}),
            "Running a rule of this kind is not served by this OneUptime server yet.",
        ),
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
