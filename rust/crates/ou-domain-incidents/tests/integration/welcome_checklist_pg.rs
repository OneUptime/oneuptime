//! Home's checklist as the server answers it (`GET /api/welcome-checklist`), beside the Setup
//! Health and the On-Call Readiness of the same project: an open step says why in the words of
//! Setup Health, as the same person reads them there, and the on-call step is ticked when
//! readiness says that a page reaches somebody. OneUptime AI, which sets up paging, is told the
//! same.

use crate::readiness_pg::{project, signed_in, CustomChannelsLicensed, Project, BOUNCED};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_ai::incidents_tool_reads::IncidentsToolReader;
use ou_base_api::HEADER_PROJECT_ID;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{CoreDomainConfig, CoreDomainState};
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::readiness::{summary, DomainPagingMethods, Status};
use ou_domain_incidents::setup_health::{DomainSetupFindings, SetupHealthSettings};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, OnCallStore, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock, UndeliveredNotificationDispatcher,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A project's Home as one of its owners opens it, and its Setup Health page for the same
/// person.
struct Home {
    core: Router,
    incidents: Router,
    ai: IncidentsAiToolReader,
    project_id: String,
    session: String,
}

impl Home {
    fn of(project: &Project, owner: Uuid, store: &PgOnCallStore) -> TestResult<Self> {
        let (auth, session) = signed_in(project, owner, "ProjectOwner")?;
        let on_call: Arc<dyn OnCallStore> = Arc::new(store.clone());
        let incidents = IncidentsDomainState::new(
            auth.clone(),
            Arc::new(PgIncidentsStore::new(project.pool.clone())),
            Arc::clone(&on_call),
            Arc::new(ReferenceAiDraftProvider),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::new(UndeliveredNotificationDispatcher),
            "home-secret",
            Arc::new(SystemClock),
            IncidentsSharedParts::in_process(),
        );
        // As on OneUptime Cloud, where the server's own email is not asked about.
        incidents.setup_health.configure(SetupHealthSettings {
            is_billing_enabled: true,
            ..SetupHealthSettings::default()
        });
        let mut core = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                billing_enabled: false,
                ..CoreDomainConfig::default()
            },
            auth,
            Arc::new(PgCoreStore::new(project.pool.clone())),
        );
        core.paging_methods = Some(Arc::new(DomainPagingMethods::new(on_call)));
        core.setup_findings = Some(Arc::new(DomainSetupFindings::new(Arc::clone(&incidents))));
        Ok(Self {
            core: ou_domain_core::build_router(Arc::new(core)),
            ai: IncidentsAiToolReader::new(Arc::clone(&incidents)),
            incidents: ou_domain_incidents::build_router(incidents),
            project_id: project.id.to_string(),
            session,
        })
    }

    async fn get(&self, router: &Router, path: &str) -> TestResult<Value> {
        let request = Request::builder()
            .uri(path)
            .header(HEADER_PROJECT_ID, &self.project_id)
            .header("authorization", format!("Bearer {}", self.session))
            .body(Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        Ok(answer)
    }

    async fn checklist(&self) -> TestResult<Value> {
        self.get(&self.core, "/api/welcome-checklist").await
    }

    /// Each open step of `list` that says why, with the check that says it. What it says is what
    /// Setup Health lists first of that check.
    async fn reasons(&self, list: &str) -> TestResult<Vec<(String, String)>> {
        // What Setup Health says is kept a minute, so it is worked out again first.
        let listed = self
            .get(&self.incidents, "/setup-health?refresh=true")
            .await?;
        let answer = self.checklist().await?;
        let mut reasons = Vec::new();
        for step in answer[list].as_array().into_iter().flatten() {
            let Some(check) = step["gap"]["check"].as_str() else {
                continue;
            };
            let findings = listed["findings"].as_array().ok_or("the findings")?;
            let finding = findings.iter().find(|finding| finding["check"] == *check);
            assert_eq!(step["gap"].get("finding"), finding, "{step}");
            assert_eq!(step["isDone"], false, "{step}");
            let step = step["step"].as_str().unwrap_or_default();
            reasons.push((step.to_string(), check.to_string()));
        }
        Ok(reasons)
    }
}

/// Writes what the project keeps of its checklist: what its owner wants to do first, and
/// whether it is finished.
async fn begun(project: &Project, goals: Value, state: Value) -> TestResult {
    sqlx::query(
        r#"UPDATE "Project" SET "goals" = $2, "welcomeChecklistState" = $3 WHERE "_id" = $1"#,
    )
    .bind(project.id)
    .bind(goals)
    .bind(state)
    .execute(&project.pool)
    .await?;
    Ok(())
}

/// The steps of a monitor whose incidents page the project's policy.
fn paging_the_policy(project: &Project) -> Value {
    let object_id = |id: Uuid| json!({ "_type": "ObjectID", "value": id.to_string() });
    json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "id": "step-1",
                "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": {
                            "id": "offline",
                            "name": "Offline",
                            "createIncidents": true,
                            "incidents": [{
                                "id": "incident-1",
                                "title": "Checkout is down",
                                "incidentSeverityId": object_id(project.severity),
                                "onCallPolicyIds": [object_id(project.policy)]
                            }]
                        }
                    }]
                } }
            }
        }] }
    })
}

#[tokio::test]
async fn an_open_step_says_why_in_the_words_of_setup_health() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    begun(&project, json!([]), json!({ "startedWithOutcomes": true })).await?;
    let olga = project.person("Olga", true).await?;
    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let home = Home::of(&project, olga, &store)?;
    let up = json!({
        "name": "Operational", "slug": "operational", "color": "#22c55e", "priority": 1,
    });
    let up = project.row("MonitorStatus", up).await?;
    let monitor = json!({
        "name": "Checkout", "slug": "checkout", "monitorType": "Website",
        "currentMonitorStatusId": up, "isNoProbeEnabledOnThisMonitor": true,
    });
    let monitor = project.row("Monitor", monitor).await?;
    let status = json!({ "name": "Status", "slug": "status" });
    let status = project.row("StatusPage", status).await?;
    let said = |on_call: &str| {
        [
            ("monitor", "monitor_not_checked"),
            ("on_call", on_call),
            ("status_page", "status_page_shows_no_monitor"),
        ]
        .map(|(step, check)| (step.to_string(), check.to_string()))
    };

    // Nothing runs the policy yet.
    assert_eq!(home.reasons("steps").await?, said("policy_not_run"));

    // An incident of the monitor does, and the policy's one level names nobody.
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(paging_the_policy(&project))
        .execute(&pool)
        .await?;
    assert_eq!(home.reasons("steps").await?, said("policy_reaches_nobody"));

    // Bo is on it, whom no page can reach.
    let bo = project.person("Bo", true).await?;
    project.on_call(bo).await?;
    assert_eq!(
        home.reasons("steps").await?,
        said("responder_cannot_be_paged")
    );

    // It has no level at all.
    for table in [
        "OnCallDutyPolicyEscalationRuleUser",
        "OnCallDutyPolicyEscalationRule",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
            .execute(&pool)
            .await?;
    }
    assert_eq!(
        home.reasons("steps").await?,
        said("policy_has_no_escalation_rules")
    );

    // What the team dismissed is no reason any more.
    let dismissal = json!({
        "recommendationType": "SetupHealth", "recommendationId": "status_page_shows_no_monitor",
        "resourceType": "StatusPage", "resourceId": status, "dismissalReason": "Not used yet",
        "createdByUserId": olga,
    });
    project.row("RecommendationDismissal", dismissal).await?;
    let [monitor, on_call, _] = said("policy_has_no_escalation_rules");
    assert_eq!(home.reasons("steps").await?, [monitor, on_call]);

    // The card "More to set up", once what the project wanted first is done.
    sqlx::query(r#"DELETE FROM "RecommendationDismissal""#)
        .execute(&pool)
        .await?;
    let finished = json!({
        "startedWithOutcomes": true, "finishedBy": "outcomes",
        "finishedAt": "2026-01-01T00:00:00.000Z",
    });
    begun(&project, json!(["uptime"]), finished).await?;
    let [_, _, status_page] = said("policy_has_no_escalation_rules");
    assert_eq!(home.reasons("moreSteps").await?, [status_page]);
    Ok(())
}

/// Leaves `user` alone on the policy's level.
async fn only_on_call(project: &Project, user: Uuid) -> TestResult {
    sqlx::query(r#"DELETE FROM "OnCallDutyPolicyEscalationRuleUser""#)
        .execute(&project.pool)
        .await?;
    project.on_call(user).await
}

/// Whether the on-call step is ticked for `asking`, and what Home knows of their phone and app.
/// On-Call Readiness says of the policy what the step does.
async fn on_call_step(
    project: &Project,
    asking: Uuid,
    store: &PgOnCallStore,
) -> TestResult<(bool, Value)> {
    let home = Home::of(project, asking, store)?;
    let answer = home.checklist().await?;
    let steps = answer["steps"].as_array().ok_or("the steps")?;
    let step = steps.iter().find(|step| step["step"] == "on_call");
    let step = step.ok_or("the on-call step")?;
    let is_ticked = step["isDone"].as_bool().ok_or("whether it is done")?;
    let policy = project.policy.to_string();
    let readiness = summary(store, &home.project_id, Some(&policy), Utc::now()).await?;
    let is_somebody_reached = readiness
        .people
        .iter()
        .any(|person| person.status != Status::NotReachable);
    assert_eq!(is_ticked, is_somebody_reached, "{readiness:?}");
    Ok((is_ticked, answer["canBePagedByPhoneOrApp"].clone()))
}

/// The on-call step is ticked by On-Call Readiness: by a method that a page arrives on, with a
/// rule or without, and not by one that is there and brings nothing.
#[tokio::test]
async fn the_on_call_step_is_ticked_when_a_page_reaches_somebody() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    begun(&project, json!([]), json!({ "startedWithOutcomes": true })).await?;
    let rule = json!({ "name": "Every incident", "isEnabled": true });
    let rule = project.row("IncidentOnCallRule", rule).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId")
           VALUES ($1, $2)"#,
    )
    .bind(rule)
    .bind(project.policy)
    .execute(&pool)
    .await?;
    let store = PgOnCallStore::new(pool.clone(), String::new(), None);

    // SMS is off in the project, and calls are on. Nobody has a rule. Ann has a number for SMS,
    // Ben one for calls, Cat an address that bounces and Dan one that does not; Eve has one
    // too, and has not joined.
    let ann = project.person("Ann", true).await?;
    project.number(ann, "UserSMS").await?;
    let ben = project.person("Ben", true).await?;
    project.number(ben, "UserCall").await?;
    let cat = project.person("Cat", true).await?;
    let address = project.email(cat, "cat@gone.test").await?;
    project
        .not_delivered(cat, "userEmailId", address, BOUNCED)
        .await?;
    let dan = project.person("Dan", true).await?;
    project.email(dan, "dan@pager.test").await?;
    let eve = project.person("Eve", false).await?;
    project.email(eve, "eve@pager.test").await?;
    let unknown = Value::Null;
    for (name, on_call, asking, expected) in [
        ("Ann", ann, ann, (false, unknown.clone())),
        ("Ben", ben, ben, (true, json!(true))),
        ("Cat", cat, cat, (false, unknown.clone())),
        ("Dan", dan, dan, (true, json!(false))),
        // Whether a page reaches whoever asks is no matter while it reaches nobody on call.
        ("Eve", eve, ben, (false, unknown.clone())),
    ] {
        only_on_call(&project, on_call).await?;
        assert_eq!(
            on_call_step(&project, asking, &store).await?,
            expected,
            "{name}"
        );
        // OneUptime AI is told the same of the person whose paging it sets up.
        let ai = Home::of(&project, on_call, &store)?.ai;
        let reach = ai.reach_of(project.id, on_call).await?;
        let is_reached = (on_call != eve).then_some(expected.0);
        assert_eq!(reach.map(|reach| reach.is_reached()), is_reached, "{name}");
    }

    // Ann's number pages her once the project has SMS on.
    only_on_call(&project, ann).await?;
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = true"#)
        .execute(&pool)
        .await?;
    let ticked = (true, json!(true));
    assert_eq!(on_call_step(&project, ann, &store).await?, ticked);

    // A channel that the server's administrator set up for everybody pages Fay, who has nothing
    // else, while the license includes custom channels.
    let fay = project.person("Fay", true).await?;
    only_on_call(&project, fay).await?;
    let channel = json!({
        "name": "Siren", "secret": "relay-secret", "webhookUrl": "https://relay.acme.test/page",
        "isEnabled": true, "pageEveryoneByDefault": true,
    });
    crate::readiness_pg::written(&pool, "CustomNotificationChannel", channel).await?;
    let licensed = store
        .clone()
        .with_enterprise_features(Arc::new(CustomChannelsLicensed));
    let by_channel = (true, json!(false));
    assert_eq!(on_call_step(&project, fay, &licensed).await?, by_channel);
    let open = (false, unknown);
    assert_eq!(on_call_step(&project, fay, &store).await?, open);

    // A policy that nothing runs, or that is archived, pages nobody.
    only_on_call(&project, ben).await?;
    let is_ticked = async || -> TestResult<bool> {
        let answer = Home::of(&project, ben, &store)?.checklist().await?;
        let steps = answer["steps"].as_array().ok_or("the steps")?;
        let step = steps.iter().find(|step| step["step"] == "on_call");
        Ok(step.is_some_and(|step| step["isDone"] == true))
    };
    assert!(is_ticked().await?);
    for (off, on) in [
        (
            r#"UPDATE "IncidentOnCallRule" SET "isEnabled" = false"#,
            r#"UPDATE "IncidentOnCallRule" SET "isEnabled" = true"#,
        ),
        (
            r#"UPDATE "OnCallDutyPolicy" SET "isArchived" = true"#,
            r#"UPDATE "OnCallDutyPolicy" SET "isArchived" = false"#,
        ),
    ] {
        sqlx::query(off).execute(&pool).await?;
        assert!(!is_ticked().await?, "{off}");
        sqlx::query(on).execute(&pool).await?;
        assert!(is_ticked().await?, "{on}");
    }
    Ok(())
}
