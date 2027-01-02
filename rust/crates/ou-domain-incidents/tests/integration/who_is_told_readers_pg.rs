//! What each reader is told by "When this goes down" and by a monitor's fire drill, asked over
//! HTTP on PostgreSQL: of a private record only who may read it once it is open, of an on-call
//! policy they may not read neither its name nor whom it pages, and of a device or a host they may
//! not read not who owns it.

use crate::on_call_world::{
    policies_json, run_sql, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, EVE,
    PROJECT,
};
use crate::who_is_told_pg::{add_monitor, monitor_steps, object_id};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
    HEADER_PROJECT_ID,
};
use ou_db_pg::{
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::PgIncidentsStore;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, RecordingNotificationDispatcher,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub(crate) const PREVIEW: &str = "/on-call-test-page/fire-drill/preview";
pub(crate) const START: &str = "/on-call-test-page/fire-drill/start";

/// The server over the world's project, with a status its monitors are set to.
pub(crate) struct Site {
    pub(crate) world: OnCallWorld,
    resolver: Arc<InMemoryAuthResolver>,
    router: Router,
    pub(crate) offline: Uuid,
}

impl Site {
    /// `None` when there is no database to test on.
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        let Some(world) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let offline = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOfflineState")
               VALUES ($1, 1, $2, 'Offline', 'offline', '#dc2626', 3, TRUE)"#,
        )
        .bind(offline)
        .bind(PROJECT)
        .execute(&world.pool)
        .await?;
        let resolver = Arc::new(InMemoryAuthResolver::default());
        resolver.add_project(ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let state = IncidentsDomainState::new(
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            Arc::new(PgIncidentsStore::new(world.pool.clone())),
            Arc::clone(&world.store),
            Arc::new(ReferenceAiDraftProvider),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::new(RecordingNotificationDispatcher::default()),
            "test-secret",
            Arc::new(ManualClock::new(Utc::now())),
            IncidentsSharedParts::in_process(),
        );
        state.set_record_service(Arc::clone(&world.service));
        Ok(Some(Self {
            router: build_router(state),
            world,
            resolver,
            offline,
        }))
    }

    /// Sets up the server's email, so that a page by email reaches somebody at once.
    pub(crate) async fn set_up_email(&self) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost", "smtpPort",
                   "smtpFromEmail", "smtpFromName")
               VALUES ($1, 1, 'Custom SMTP', 'smtp.example.com', 587, 'alerts@example.com', 'OneUptime')
               ON CONFLICT ("_id") DO UPDATE SET
                   "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
                   "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                   "smtpFromName" = EXCLUDED."smtpFromName""#,
        )
        .bind(Uuid::nil())
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// Serves the project's records under `/api` too, as the Dashboard lists them.
    fn serve_records(&mut self) {
        let records = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(self.world.pool.clone(), None)),
            auth_resolver: self.resolver.clone(),
            service_config: PgServiceConfig {
                hooks: self.world.service.hooks().clone(),
                ..PgServiceConfig::default()
            },
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        self.router = self.router.clone().merge(records);
    }

    /// `person`, signed in with `permissions` in the project.
    fn sign_in(&self, person: Uuid, permissions: Vec<UserPermission>) -> TestResult<String> {
        self.resolver.set_user_global_permissions(
            person.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        self.resolver.set_user_tenant_permissions(
            person.to_string(),
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: person.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        Ok(format!("Bearer {token}"))
    }

    /// `person`, signed in with the one permission `permission`.
    pub(crate) fn with(&self, person: Uuid, permission: &str) -> TestResult<String> {
        self.sign_in(person, vec![UserPermission::allow(permission)])
    }

    /// `person`, who may read the monitors labelled `label` and nothing else.
    fn reader_of_label(&self, person: Uuid, label: Uuid) -> TestResult<String> {
        let label = label.to_string();
        self.sign_in(
            person,
            vec![UserPermission::allow("ReadProjectMonitor").with_labels([label.as_str()])],
        )
    }

    pub(crate) async fn ask(
        &self,
        reader: &str,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(HEADER_PROJECT_ID, PROJECT.to_string())
            .header("authorization", reader)
            .header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// The monitor's "When this goes down", as `reader` is told it.
    pub(crate) async fn card(&self, reader: &str, monitor: Uuid) -> TestResult<Value> {
        let uri = format!("/who-is-told/monitor/{monitor}");
        let (status, card) = self.ask(reader, Method::GET, &uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{card}");
        Ok(card)
    }

    /// The titles of the failures a drill of the monitor offers `reader`.
    async fn drills(&self, reader: &str, monitor: Uuid) -> TestResult<Vec<String>> {
        let (status, preview) = self
            .ask(
                reader,
                Method::POST,
                PREVIEW,
                Some(json!({ "monitorId": monitor })),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{preview}");
        Ok(preview["events"]
            .as_array()
            .ok_or("no events")?
            .iter()
            .filter_map(|event| event["title"].as_str().map(str::to_string))
            .collect())
    }

    async fn last_drill(&self, reader: &str, monitor: Uuid) -> TestResult<(StatusCode, Value)> {
        let uri = format!("/on-call-test-page/fire-drill/last/{monitor}");
        self.ask(reader, Method::GET, &uri, None).await
    }

    /// A monitor that opens `incident` and `alert`.
    async fn monitor(
        &self,
        name: &str,
        incident: Option<Value>,
        alert: Option<Value>,
    ) -> TestResult<Uuid> {
        add_monitor(
            &self.world.pool,
            (PROJECT, self.offline),
            name,
            "Website",
            false,
            monitor_steps(self.offline, incident, alert),
        )
        .await
    }

    /// A label that `monitor` has.
    async fn label(&self, name: &str, monitor: Uuid) -> TestResult<Uuid> {
        let label = self.new_label(name).await?;
        self.put_label(label, monitor).await?;
        Ok(label)
    }

    pub(crate) async fn new_label(&self, name: &str) -> TestResult<Uuid> {
        let label = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $3, '#22c55e')"#,
        )
        .bind(label)
        .bind(PROJECT)
        .bind(name)
        .execute(&self.world.pool)
        .await?;
        Ok(label)
    }

    pub(crate) async fn put_label(&self, label: Uuid, monitor: Uuid) -> TestResult {
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(monitor)
            .bind(label)
            .execute(&self.world.pool)
            .await?;
        Ok(())
    }
}

/// What a criteria opens of `kind`, at the highest severity, as the Dashboard saves it.
pub(crate) fn opens(kind: Kind, id: &str, title: &str, policies: &[Uuid]) -> Value {
    json!({
        "id": id,
        "title": title,
        kind.severity_column(): object_id(kind.severity(Severity::Critical)),
        "onCallPolicyIds": policies.iter().map(|policy| object_id(*policy)).collect::<Vec<_>>(),
    })
}

/// The breaks of a card that are about a policy: what each is, its policy's name, the person it
/// names and what it says.
fn breaks_of_policies(card: &Value) -> Vec<Value> {
    card["breaks"]
        .as_array()
        .map(|breaks| {
            breaks
                .iter()
                .filter(|brk| brk["policyId"].is_string())
                .map(|brk| {
                    json!([
                        brk["kind"],
                        brk["policyName"],
                        brk["userName"],
                        brk["message"]
                    ])
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A drill offered every member the private alerts of a monitor, with their titles and the
/// policies they page, and started them for whoever may test those policies.
#[tokio::test]
async fn a_private_alert_is_drilled_and_shown_only_to_who_may_read_it() -> TestResult {
    let site = ou_testkit::or_skip!(Site::new().await?);
    let primary = site.world.policy("Primary", &[(&[BOB], 5)]).await?;
    let quiet = site.world.policy("Quiet", &[(&[CAT], 5)]).await?;
    let mut private = opens(Kind::Alert, "slow", "A customer's data is slow", &[quiet]);
    private["isPrivate"] = json!(true);
    private["ownerUserIds"] = json!([object_id(DAN)]);
    let monitor = site
        .monitor(
            "Checkout",
            Some(opens(
                Kind::Incident,
                "down",
                "{{monitorName}} is down",
                &[primary],
            )),
            Some(private),
        )
        .await?;

    let owner = site.with(ADA, "ProjectOwner")?;
    let its_owner = site.with(DAN, "ProjectMember")?;
    for reader in [&owner, &its_owner] {
        assert_eq!(
            site.drills(reader, monitor).await?,
            ["Checkout is down", "A customer's data is slow"]
        );
    }
    // Somebody it pages may not read it for that.
    let member = site.with(CAT, "ProjectMember")?;
    assert_eq!(site.drills(&member, monitor).await?, ["Checkout is down"]);
    let private_key = json!({ "monitorId": monitor, "eventKey": "offline:Alert:slow:1" });
    for uri in [PREVIEW, START] {
        let (status, refused) = site
            .ask(&member, Method::POST, uri, Some(private_key.clone()))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(
            refused["message"],
            "This monitor's criteria or on-call rules changed since the fire drill was opened, so nothing was paged. Open the fire drill again to see what it pages now."
        );
    }
    let runs: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "OnCallDutyPolicyExecutionLog""#)
        .fetch_one(&site.world.pool)
        .await?;
    assert_eq!(runs, 0);

    // The card says that it opens, how bad it is and that it is private.
    assert_eq!(
        site.card(&member, monitor).await?["criteria"][0]["events"][1],
        json!({
            "kind": "Alert",
            "title": "",
            "severityName": "Critical",
            "owners": { "source": "Named", "userNames": [], "teamNames": [] },
            "ownerRules": [],
            "rules": [],
            "policies": [],
            "statusPages": [],
            "isPrivate": true,
            "privacyRules": [],
            "isHidden": true,
        })
    );
    let (status, started) = site
        .ask(&its_owner, Method::POST, START, Some(private_key))
        .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["runs"][0]["policyName"], "Quiet");
    Ok(())
}

/// A drill was made of the criteria alone: with the title as it is written, which no rule on the
/// monitor's name matched, and without the incident that an alert incident rule declares.
#[tokio::test]
async fn a_drill_offers_the_incident_that_an_alert_becomes() -> TestResult {
    let site = ou_testkit::or_skip!(Site::new().await?);
    let quiet = site.world.policy("Quiet", &[(&[CAT], 5)]).await?;
    let payments = site.world.policy("Payments", &[(&[BOB], 5)]).await?;
    let slow = opens(Kind::Alert, "slow", "{{monitorName}} is slow", &[quiet]);
    let monitor = site.monitor("Checkout", None, Some(slow)).await?;
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Every alert', 1, TRUE, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(Kind::Incident.severity(Severity::Critical))
    .execute(&site.world.pool)
    .await?;
    let rule = site
        .world
        .on_call_rule(
            Kind::Incident,
            "Checkout",
            "Right Away",
            Severity::Critical,
            &[payments],
        )
        .await?;
    sqlx::query(r#"UPDATE "IncidentOnCallRule" SET "incidentTitlePattern" = $2 WHERE "_id" = $1"#)
        .bind(rule)
        .bind("^Checkout is")
        .execute(&site.world.pool)
        .await?;

    let owner = site.with(ADA, "ProjectOwner")?;
    assert_eq!(
        site.drills(&owner, monitor).await?,
        ["Checkout is slow", "Checkout is slow"]
    );
    let (status, started) = site
        .ask(
            &owner,
            Method::POST,
            START,
            Some(json!({ "monitorId": monitor, "eventKey": "offline:Incident:slow:0:declared" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(started["runs"][0]["policyName"], "Payments");
    Ok(())
}

/// The breaks named the policies a reader may not read, the people those page and why a page
/// does not reach them, and told everybody that a private record pages nobody.
#[tokio::test]
async fn a_break_tells_nothing_of_a_policy_or_a_record_its_reader_may_not_read() -> TestResult {
    let site = ou_testkit::or_skip!(Site::new().await?);
    let night = site.world.policy("Night shift", &[]).await?;
    let payments = site.world.policy("Payments", &[(&[BOB], 5)]).await?;
    // Nothing reaches Bob.
    sqlx::query(r#"UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = $1"#)
        .bind(BOB)
        .execute(&site.world.pool)
        .await?;
    let mut private = opens(Kind::Alert, "slow", "A customer's data is slow", &[]);
    private["isPrivate"] = json!(true);
    let monitor = site
        .monitor(
            "Checkout",
            Some(opens(
                Kind::Incident,
                "down",
                "{{monitorName}} is down",
                &[night, payments],
            )),
            Some(private),
        )
        .await?;

    let pages_nobody = |card: &Value| {
        card["breaks"].as_array().is_some_and(|breaks| {
            breaks
                .iter()
                .any(|brk| brk["recordKind"] == "Alert" && brk["policyId"].is_null())
        })
    };
    let owner = site.card(&site.with(ADA, "ProjectOwner")?, monitor).await?;
    assert_eq!(
        breaks_of_policies(&owner),
        [
            json!([
                "PolicyHasNoLevels",
                "Night shift",
                null,
                "On-call policy Night shift has no escalation rules, so it pages nobody. Add people, a team or a schedule to it."
            ]),
            json!([
                "PersonUnreachable",
                "Payments",
                "Bob Kahn",
                "Bob Kahn has no verified notification method, so a page won't reach them."
            ]),
        ]
    );
    assert!(pages_nobody(&owner), "{owner}");

    let reader = site
        .card(&site.with(CAT, "ReadProjectMonitor")?, monitor)
        .await?;
    assert_eq!(
        breaks_of_policies(&reader),
        [json!([
            "PolicyHasNoLevels",
            null,
            null,
            "An on-call policy has no escalation rules, so it pages nobody. Add people, a team or a schedule to it."
        ])]
    );
    assert!(!pages_nobody(&reader), "{reader}");
    let said = reader.to_string();
    for hidden in ["Night shift", "Payments", "Bob"] {
        assert!(!said.contains(hidden), "{hidden}: {said}");
    }
    Ok(())
}

/// The name of a parent the reader may not read was left out, and its status was told.
#[tokio::test]
async fn the_status_of_a_parent_is_told_to_who_may_read_the_parent() -> TestResult {
    let site = ou_testkit::or_skip!(Site::new().await?);
    let database = site.monitor("Core database", None, None).await?;
    let shop = site.monitor("Shop", None, None).await?;
    sqlx::query(
        r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1, $2)"#,
    )
    .bind(shop)
    .bind(database)
    .execute(&site.world.pool)
    .await?;
    let label = site.label("shop", shop).await?;

    let card = site.card(&site.with(ADA, "ProjectOwner")?, shop).await?;
    assert_eq!(
        card["dependencies"],
        json!([{
            "monitorId": database,
            "monitorName": "Core database",
            "currentStatusName": "Offline",
            "isCurrentlySuppressing": true,
        }])
    );
    let card = site.card(&site.reader_of_label(CAT, label)?, shop).await?;
    assert_eq!(
        card["dependencies"],
        json!([{ "monitorId": database, "monitorName": "", "isCurrentlySuppressing": true }])
    );
    Ok(())
}

/// Any member of the project read a monitor's last drill, with the names of its policies and of
/// who acknowledged, whatever they may read.
#[tokio::test]
async fn a_monitor_s_last_drill_is_told_to_who_may_read_the_monitor_and_every_test_of_it(
) -> TestResult {
    let site = ou_testkit::or_skip!(Site::new().await?);
    let primary = site.world.policy("Primary", &[(&[BOB], 5)]).await?;
    let monitor = site
        .monitor(
            "Checkout",
            Some(opens(
                Kind::Incident,
                "down",
                "{{monitorName}} is down",
                &[primary],
            )),
            None,
        )
        .await?;
    let other = site.monitor("Search", None, None).await?;
    let label = site.label("search", other).await?;

    let owner = site.with(ADA, "ProjectOwner")?;
    let (status, started) = site
        .ask(
            &owner,
            Method::POST,
            START,
            Some(json!({ "monitorId": monitor, "eventKey": "offline:Incident:down:0" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{started}");

    let member = site.with(DAN, "ProjectMember")?;
    for reader in [&owner, &member] {
        let (status, last) = site.last_drill(reader, monitor).await?;
        assert_eq!(status, StatusCode::OK, "{last}");
        assert_eq!(last["fireDrill"]["fireDrillId"], started["fireDrillId"]);
        assert_eq!(last["fireDrill"]["runs"][0]["policyName"], "Primary");
    }
    // Who may read the monitor and not its policies' execution logs is told of no drill.
    let monitors_only = site.with(CAT, "ReadProjectMonitor")?;
    assert_eq!(
        site.last_drill(&monitors_only, monitor).await?,
        (StatusCode::OK, json!({ "fireDrill": null }))
    );
    let of_another = site.reader_of_label(CAT, label)?;
    let (status, refused) = site.last_drill(&of_another, monitor).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["message"], "Monitor not found.");
    Ok(())
}

/// Steps that open an incident and ask an address with a token of their own.
fn steps_with_a_token(status: Uuid, token: &str) -> Value {
    let incident = json!({ "id": "down", "title": "{{monitorName}} is down" });
    let mut steps = monitor_steps(status, Some(incident), None);
    steps["value"]["monitorStepsInstanceArray"][0]["value"]["requestHeaders"] =
        json!({ "Authorization": format!("Bearer {token}") });
    steps
}

/// The drill of a monitor that opens [`steps_with_a_token`]'s incident.
fn drill_of(monitor: Value) -> Value {
    json!({ "monitorId": monitor, "eventKey": "offline:Incident:down:0" })
}

/// A drill is only of a monitor of its own project: the ID of another project's is answered as
/// one that does not exist, and starts no test. The list of the tests that were started tells of
/// their monitor its name, and neither what it asks nor with which credentials.
#[tokio::test]
async fn a_drill_is_only_of_a_monitor_of_its_project() -> TestResult {
    let mut site = ou_testkit::or_skip!(Site::new().await?);
    site.serve_records();
    let world = &site.world;
    // The project pages about every incident, so it would about theirs.
    let primary = world.policy("Primary", &[(&[BOB], 5)]).await?;
    world
        .on_call_rule(
            Kind::Incident,
            "Every incident",
            "Right Away",
            Severity::Critical,
            &[primary],
        )
        .await?;
    let (theirs, their_status) = (Uuid::new_v4(), Uuid::new_v4());
    run_sql(
        &world.pool,
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{theirs}', 1, 'Globex', 'globex');
               INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOfflineState")
               VALUES ('{their_status}', 1, '{theirs}', 'Offline', 'offline', '#dc2626', 3, TRUE);"#
        ),
    )
    .await?;
    let monitor = async |project: Uuid, status: Uuid, name: &str, token: &str| {
        let steps = steps_with_a_token(status, token);
        add_monitor(&world.pool, (project, status), name, "API", false, steps).await
    };
    let their_monitor = monitor(theirs, their_status, "Globex billing", "their-token").await?;
    let our_monitor = monitor(PROJECT, site.offline, "Billing", "our-token").await?;

    let owner = site.with(ADA, "ProjectOwner")?;
    let draft = json!({
        "monitorType": "API", "name": "Billing", "monitorId": their_monitor,
        "monitorSteps": steps_with_a_token(site.offline, "our-token"),
    });
    // Theirs, however it is written, and one that nobody has, are answered alike.
    let written = [
        json!(their_monitor),
        json!(format!(" {} ", their_monitor.to_string().to_uppercase())),
        json!(Uuid::new_v4()),
    ];
    let mut asked = Vec::new();
    for uri in [START, PREVIEW] {
        let drills = written.iter().cloned().map(drill_of);
        asked.extend(drills.map(|drill| (Method::POST, uri.to_string(), Some(drill))));
    }
    let get = |uri: &str| (Method::GET, format!("{uri}/{their_monitor}"), None);
    asked.extend([
        get("/who-is-told/monitor"),
        get("/on-call-test-page/fire-drill/last"),
        (Method::POST, "/who-is-told/draft".to_string(), Some(draft)),
    ]);
    for (method, uri, body) in asked {
        let (status, refused) = site.ask(&owner, method, &uri, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {refused}");
        assert_eq!(refused["message"], "Monitor not found.", "{uri}");
        assert!(!refused.to_string().contains("Globex"), "{uri}: {refused}");
    }
    let runs = async |select: Value| {
        let uri = "/api/on-call-duty-policy-execution-log/get-list";
        let body = json!({ "query": {}, "select": select });
        site.ask(&owner, Method::POST, uri, Some(body)).await
    };
    let of_monitor = |column: &str| json!({ "testPageFireDrillMonitor": { column: true } });
    let (status, listed) = runs(of_monitor("name")).await?;
    assert_eq!((status, &listed["data"]), (StatusCode::OK, &json!([])));

    // Of its own monitor it starts, and the tests it started say its name, and nothing it asks with.
    let drill = Some(drill_of(json!(our_monitor)));
    let (status, started) = site.ask(&owner, Method::POST, START, drill).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let (status, listed) = runs(of_monitor("name")).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["data"][0]["testPageFireDrillMonitor"]["name"],
        "Billing"
    );
    for column in [
        "monitorSteps",
        "incomingRequestSecretKey",
        "serverMonitorSecretKey",
        "createdByUser",
    ] {
        let (status, refused) = runs(of_monitor(column)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{column}: {refused}");
        assert!(!refused.to_string().contains("our-token"), "{refused}");
    }
    Ok(())
}

/// Who may test a policy, and read only some monitors, drills only those.
#[tokio::test]
async fn a_drill_is_only_of_a_monitor_its_caller_may_read() -> TestResult {
    let site = ou_testkit::or_skip!(Site::new().await?);
    let world = &site.world;
    let primary = world.policy("Primary", &[(&[BOB], 5)]).await?;
    let opens_incident = || opens(Kind::Incident, "down", "It is down", &[primary]);
    let billing = site
        .monitor("Billing", Some(opens_incident()), None)
        .await?;
    let search = site.monitor("Search", Some(opens_incident()), None).await?;
    let label = site.label("search", search).await?.to_string();
    let caller = site.sign_in(
        CAT,
        vec![
            UserPermission::allow("ReadProjectMonitor").with_labels([label.as_str()]),
            UserPermission::allow("ReadProjectOnCallDutyPolicy"),
            UserPermission::allow("EditProjectOnCallDutyPolicy"),
        ],
    )?;
    let drill = async |uri: &str, monitor: Uuid| {
        let drill = Some(drill_of(json!(monitor)));
        site.ask(&caller, Method::POST, uri, drill).await
    };
    for uri in [START, PREVIEW] {
        let (status, refused) = drill(uri, billing).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {refused}");
        assert_eq!(refused["message"], "Monitor not found.", "{uri}");
    }
    let runs: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "OnCallDutyPolicyExecutionLog""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(runs, 0);
    let (status, started) = drill(START, search).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["runs"][0]["policyName"], "Primary");
    Ok(())
}

/// Who owns a network device or a host owns what a monitor of it opens. The card names them to who
/// may read that device or host, and tells anybody else that there are others.
#[tokio::test]
async fn owners_that_come_from_a_resource_are_named_to_who_may_read_it() -> TestResult {
    let site = ou_testkit::or_skip!(Site::new().await?);
    let world = &site.world;
    let mut incident = opens(Kind::Incident, "down", "It is down", &[]);
    incident["ownerUserIds"] = json!([object_id(BOB)]);
    let mut alert = opens(Kind::Alert, "slow", "It is slow", &[]);
    alert["ownerUserIds"] = json!([object_id(DAN)]);
    alert["isPrivate"] = json!(true);
    let (device, host) = (Uuid::new_v4(), Uuid::new_v4());
    let mut steps = monitor_steps(site.offline, Some(incident), Some(alert));
    steps["value"]["monitorStepsInstanceArray"][0]["value"]["networkDeviceMonitor"] =
        json!({ "networkDeviceId": device });
    let monitor = add_monitor(
        &world.pool,
        (PROJECT, site.offline),
        "Core switch",
        "Network Device",
        false,
        steps,
    )
    .await?;
    // Cat owns the device, and Eve, whom no email reaches; Ada owns the host.
    run_sql(
        &world.pool,
        format!(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname")
               VALUES ('{device}', 1, '{PROJECT}', 'Core switch', 'core-switch', 'core.example.com');
               INSERT INTO "NetworkDeviceOwnerUser" ("version", "projectId", "networkDeviceId", "userId")
               VALUES (1, '{PROJECT}', '{device}', '{CAT}'), (1, '{PROJECT}', '{device}', '{EVE}');
               INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
               VALUES ('{host}', 1, '{PROJECT}', 'web-1', 'web-1', 'web-1');
               INSERT INTO "HostOwnerUser" ("version", "projectId", "hostId", "userId")
               VALUES (1, '{PROJECT}', '{host}', '{ADA}');
               INSERT INTO "MonitorHost" ("monitorId", "hostId") VALUES ('{monitor}', '{host}');"#
        ),
    )
    .await?;
    for table in ["IncidentOwnerRule", "AlertOwnerRule"] {
        let owners = json!({
            "projectId": PROJECT, "name": "Host owners", "isEnabled": true,
            "inheritOwnersFromHosts": true,
        });
        world.create_row(table, owners).await?;
    }
    // The alert becomes an incident that takes its owners, and Cat makes an on-call rule match it.
    let declare = json!({
        "projectId": PROJECT, "name": "Declare", "isEnabled": true,
        "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
    });
    world.create_row("AlertIncidentRule", declare).await?;
    let policy = world.policy("Primary", &[(&[BOB], 5)]).await?;
    let on_call = json!({
        "projectId": PROJECT, "name": "What Cat owns", "isEnabled": true,
        "criteria": { "schemaVersion": 1, "filterCondition": "All",
            "filters": [{ "field": "alertOwners", "operator": "HasAnyOf", "value": [CAT] }] },
        "onCallDutyPolicies": policies_json(&[policy]),
    });
    let on_call = world.create_row("AlertOnCallRule", on_call).await?;

    // Of the incident, the alert and the incident it becomes: who is emailed, whether others are,
    // and the device whose owner no email reaches. Then who makes the on-call rule match.
    let told = async |reader: &str| -> TestResult<Value> {
        let card = site.card(reader, monitor).await?;
        let events = &card["criteria"][0]["events"];
        let owners = |event: &Value| {
            let owners = &event["owners"];
            json!([
                owners["userNames"],
                owners["hasHiddenOwners"],
                owners["notReached"][0]["networkDeviceId"]
            ])
        };
        assert_eq!(events[1]["rules"][0]["id"], json!(on_call), "{card}");
        Ok(json!({
            "incident": owners(&events[0]),
            "alert": owners(&events[1]),
            "declared": owners(&events[1]["declares"]["incident"]),
            "matches": events[1]["ownerMatches"],
        }))
    };
    let everybody = json!({
        "incident": [["Bob Kahn", "Cat Stevens", "Ada Lovelace"], null, device],
        "alert": [["Dan Rather", "Cat Stevens", "Ada Lovelace"], null, device],
        "declared": [["Dan Rather", "Cat Stevens", "Ada Lovelace"], null, null],
        "matches": [{ "ruleId": on_call, "ownerNames": ["Cat Stevens"] }],
    });
    assert_eq!(told(&site.with(ADA, "ProjectOwner")?).await?, everybody);

    let dan_reads = |more: Vec<UserPermission>| {
        let mut permissions = vec![
            UserPermission::allow("ReadProjectMonitor"),
            UserPermission::allow("ReadAlertOnCallRule"),
        ];
        permissions.extend(more);
        site.sign_in(DAN, permissions)
    };
    assert_eq!(
        told(&dan_reads(Vec::new())?).await?,
        json!({
            "incident": [["Bob Kahn"], true, null],
            "alert": [["Dan Rather"], true, null],
            "declared": [["Dan Rather"], true, null],
            "matches": null,
        })
    );
    // Every device, and the hosts with a label that this one does not have.
    let label = site.new_label("Payments").await?.to_string();
    let some = dan_reads(vec![
        UserPermission::allow("ReadNetworkDevice"),
        UserPermission::allow("ReadHost").with_labels([label.as_str()]),
    ])?;
    assert_eq!(
        told(&some).await?,
        json!({
            "incident": [["Bob Kahn", "Cat Stevens"], true, device],
            "alert": [["Dan Rather", "Cat Stevens"], true, device],
            "declared": [["Dan Rather", "Cat Stevens"], true, null],
            "matches": [{ "ruleId": on_call, "ownerNames": ["Cat Stevens"] }],
        })
    );
    let all = dan_reads(vec![
        UserPermission::allow("ReadNetworkDevice"),
        UserPermission::allow("ReadHost"),
    ])?;
    assert_eq!(told(&all).await?, everybody);

    // A page that reaches both of them as the alert opens takes them out of its email, which
    // goes to nobody else then. That is said to who may read the policy that pages them, and only
    // once the server can send email: before, a page by email reaches nobody.
    let both = world.policy("Both", &[(&[CAT, ADA], 5)]).await?;
    run_sql(
        &world.pool,
        format!(
            r#"UPDATE "AlertOnCallRuleOnCallDutyPolicy" SET "onCallDutyPolicyId" = '{both}'
               WHERE "alertOnCallRuleId" = '{on_call}'"#
        ),
    )
    .await?;
    let reads_policies = || dan_reads(vec![UserPermission::allow("ReadProjectOnCallDutyPolicy")]);
    let others_too = json!([["Dan Rather"], true, null]);
    assert_eq!(told(&reads_policies()?).await?["alert"], others_too);
    site.set_up_email().await?;
    assert_eq!(told(&dan_reads(Vec::new())?).await?["alert"], others_too);
    let told = told(&reads_policies()?).await?;
    assert_eq!(told["alert"], json!([["Dan Rather"], null, null]), "{told}");
    assert_eq!(
        told["incident"],
        json!([["Bob Kahn"], true, null]),
        "{told}"
    );
    Ok(())
}
