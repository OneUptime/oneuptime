//! Custom notification channels are an Enterprise feature (#15262): on a live PostgreSQL, a
//! custom channel's test send is refused, in the edition's words, without a license that
//! includes custom channels - nothing is read or sent, so the channel's delivery health is not
//! touched - and the welcome checklist counts no responder reached through a custom channel
//! while custom channels are not active (Node's `CustomChannelEdition`, `getChannelsThatAreOn`).
//! A person's test send follows Node's rules (#15355): any member, a channel that is on, a
//! project of theirs.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::enterprise_features::{COMMUNITY_EDITION_MESSAGE, LICENSE_REQUIRED_MESSAGE};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    build_router, CommunityEditionFeatures, CoreDomainConfig, CoreDomainState, EnterpriseFeatures,
    ProjectStore,
};
use ou_notifications::mqtt_broker::{AskedForFive, Broker};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyError = Box<dyn std::error::Error>;

const JWT_SECRET: &str = "custom-channels-license-pg-secret";

/// An Enterprise server whose license includes custom channels.
#[derive(Debug)]
struct CustomChannelsLicensed;

impl EnterpriseFeatures for CustomChannelsLicensed {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "custom-notification-channels"
    }
}

/// An Enterprise server whose license leaves custom channels out.
#[derive(Debug)]
struct LicenseWithoutCustomChannels;

impl EnterpriseFeatures for LicenseWithoutCustomChannels {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "help-and-support"
    }
}

/// A row of `table` written as it is, with the defaults of the columns it leaves out.
async fn written(pool: &PgPool, table: &str, mut data: Value) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    data["_id"] = json!(id);
    data["version"] = json!(1);
    let columns: Vec<String> = data
        .as_object()
        .into_iter()
        .flat_map(|row| row.keys())
        .map(|column| format!("\"{column}\""))
        .collect();
    let columns = columns.join(", ");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    )))
    .bind(data)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project, its owner Olga and the server's master admin, and a custom channel that pages
/// everyone at an address the server refuses to call - so a test send that is tried fails, and
/// says so in the channel's delivery health.
struct World {
    pool: PgPool,
    project: Uuid,
    channel: Uuid,
    olga: Uuid,
    olga_jwt: String,
    admin_jwt: String,
    resolver: Arc<InMemoryAuthResolver>,
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    let project = written(
        &pool,
        "Project",
        json!({ "name": "Acme", "slug": format!("acme-{}", Uuid::new_v4().simple()) }),
    )
    .await?;
    let mut users = Vec::new();
    for (name, email) in [("Olga", "olga@acme.test"), ("Ada", "ada@acme.test")] {
        let slug = format!("{}-{}", name.to_lowercase(), Uuid::new_v4().simple());
        let user = json!({ "name": name, "email": email, "slug": slug, "isEmailVerified": true });
        users.push(written(&pool, "User", user).await?);
    }
    let [olga, admin] = users[..] else {
        return Err("two people".into());
    };
    let channel = written(
        &pool,
        "CustomNotificationChannel",
        json!({
            "name": "Ops Relay", "secret": "relay-secret", "transport": "http",
            "webhookUrl": "http://127.0.0.1:9/page", "isEnabled": true,
            "pageEveryoneByDefault": true,
        }),
    )
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        olga.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        olga.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let jwt = |id: Uuid, is_master_admin: bool| {
        resolver.sign_user_jwt(&UserSessionClaims {
            user_id: id.to_string(),
            is_master_admin,
            session_id: None,
            exp: None,
        })
    };
    let (olga_jwt, admin_jwt) = (jwt(olga, false)?, jwt(admin, true)?);
    Ok(World {
        pool,
        project,
        channel,
        olga,
        olga_jwt,
        admin_jwt,
        resolver,
    })
}

impl World {
    /// The server's routes, on a server whose features `features` says.
    fn app(&self, features: Arc<dyn EnterpriseFeatures>) -> Router {
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            self.resolver.clone(),
            Arc::new(PgCoreStore::new(self.pool.clone())),
        );
        state.config.billing_enabled = false;
        state.enterprise_features = features;
        build_router(Arc::new(state))
    }

    /// Posts `body` to `uri` as `jwt`, in the project: the status and the JSON answered.
    async fn post(
        &self,
        app: &Router,
        uri: &str,
        jwt: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), AnyError> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(HEADER_PROJECT_ID, self.project.to_string())
            .header("cookie", format!("user-token={jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    /// What the channel's delivery health says: written by every send that is tried.
    async fn delivery_health(&self) -> Result<Option<Value>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
        )
        .bind(self.channel)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn forget_delivery_health(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "CustomNotificationChannel" SET "deliveryHealth" = NULL WHERE "_id" = $1"#,
        )
        .bind(self.channel)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// A person's test and the master admin's: tried with a license that includes custom channels,
/// and otherwise refused with a 402 in the edition's words, nothing read or sent.
#[tokio::test]
async fn a_custom_channels_test_send_is_refused_without_a_license_and_nothing_is_sent() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let person = "/api/custom-notification-channel/test";
    let instance = "/api/custom-notification-channel/instance/test";
    let tests = [
        (
            person,
            world.olga_jwt.clone(),
            json!({ "customNotificationChannelId": world.channel, "projectId": world.project }),
        ),
        (
            instance,
            world.admin_jwt.clone(),
            json!({ "customNotificationChannelId": world.channel }),
        ),
    ];

    // Licensed: each test is tried - at an address the server refuses to call - and the
    // channel's delivery health says it failed.
    let licensed = world.app(Arc::new(CustomChannelsLicensed));
    for (uri, jwt, body) in &tests {
        world.forget_delivery_health().await?;
        let (status, answer) = world.post(&licensed, uri, jwt, body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        assert_eq!(answer["ok"], json!(false), "{uri}: {answer}");
        let health = world
            .delivery_health()
            .await?
            .ok_or("the health of a tried send")?;
        assert!(health["failingSince"].is_string(), "{uri}: {health}");
    }

    // Without a license that includes custom channels: refused, in the edition's words, and the
    // channel is never read or called.
    world.forget_delivery_health().await?;
    for (features, refusal) in [
        (
            Arc::new(CommunityEditionFeatures) as Arc<dyn EnterpriseFeatures>,
            COMMUNITY_EDITION_MESSAGE,
        ),
        (
            Arc::new(LicenseWithoutCustomChannels),
            LICENSE_REQUIRED_MESSAGE,
        ),
    ] {
        let app = world.app(features);
        for (uri, jwt, body) in &tests {
            let (status, answer) = world.post(&app, uri, jwt, body.clone()).await?;
            assert_eq!(
                (status, answer["message"].as_str()),
                (StatusCode::PAYMENT_REQUIRED, Some(refusal)),
                "{uri}: {answer}"
            );
        }
        assert_eq!(world.delivery_health().await?, None);
    }
    Ok(())
}

/// A person sends a custom channel's test to themselves in a project they are a member of
/// (Node's `CustomNotificationChannelAPI` and `TestSendAccess`): Mia, a member who is neither
/// Owner nor Admin, may. A channel a master admin turned off, one deleted since, and a project
/// she is not in are refused in Node's words, nothing sent; the answer is the one the
/// Notification Methods page reads.
#[tokio::test]
async fn any_member_tests_a_channel_that_is_on_in_a_project_of_theirs() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let slug = format!("mia-{}", Uuid::new_v4().simple());
    let mia =
        json!({ "name": "Mia", "email": "mia@acme.test", "slug": slug, "isEmailVerified": true });
    let mia = written(&world.pool, "User", mia).await?;
    world.resolver.set_user_global_permissions(
        mia.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![world.project.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    world.resolver.set_user_tenant_permissions(
        mia.to_string(),
        world.project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectMember")],
        },
        Vec::new(),
    );
    let mia_jwt = world.resolver.sign_user_jwt(&UserSessionClaims {
        user_id: mia.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let app = world.app(Arc::new(CustomChannelsLicensed));
    let uri = "/api/custom-notification-channel/test";
    let body = json!({ "customNotificationChannelId": world.channel, "projectId": world.project });

    // Sent - to an address the server refuses to call - and said in Node's answer.
    world.forget_delivery_health().await?;
    let (status, answer) = world.post(&app, uri, &mia_jwt, body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let keys: Vec<&String> = answer.as_object().ok_or("an answer")?.keys().collect();
    assert_eq!(
        keys,
        ["ok", "responseStatusCode", "statusMessage"],
        "{answer}"
    );
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert!(answer["statusMessage"].is_string(), "{answer}");
    assert!(world.delivery_health().await?.is_some());

    // In a project she is not a member of: refused like another project's data.
    world.forget_delivery_health().await?;
    let elsewhere =
        json!({ "customNotificationChannelId": world.channel, "projectId": Uuid::new_v4() });
    let (status, answer) = world.post(&app, uri, &mia_jwt, elsewhere).await?;
    assert_eq!(
        (status, answer["message"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("You are not authorized to access this project's data.")
        ),
        "{answer}"
    );

    // Turned off, then deleted: refused, and nothing is sent.
    for (change, refusal) in [
        (
            r#"UPDATE "CustomNotificationChannel" SET "isEnabled" = false WHERE "_id" = $1"#,
            "Ops Relay is turned off.",
        ),
        (
            r#"UPDATE "CustomNotificationChannel" SET "deletedAt" = NOW() WHERE "_id" = $1"#,
            "This custom channel no longer exists.",
        ),
    ] {
        sqlx::query(change)
            .bind(world.channel)
            .execute(&world.pool)
            .await?;
        let (status, answer) = world.post(&app, uri, &mia_jwt, body.clone()).await?;
        assert_eq!(
            (status, answer["message"].as_str()),
            (StatusCode::BAD_REQUEST, Some(refusal)),
            "{answer}"
        );
    }
    assert_eq!(world.delivery_health().await?, None);
    Ok(())
}

/// A test arrives at an MQTT broker as a page does, with the signature and the event that the
/// company's app checks: a person's, and the master admin's, of a channel or of settings that
/// are not saved yet (#17660).
#[tokio::test]
async fn a_test_arrives_at_the_broker_as_a_page_does() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // The broker is on this machine.
    std::env::set_var("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
    let world = world(pool).await?;
    let app = world.app(Arc::new(CustomChannelsLicensed));
    let broker = Broker::start(AskedForFive::SpeaksIt).await?;
    let settings = json!({
        "transport": "mqtt",
        "mqttBrokerUrl": format!("ws://{}/mqtt", broker.address),
        "mqttTopicTemplate": "pages/{{user.id}}",
        "mqttQos": 2,
        "secret": "the pager app's secret",
    });
    sqlx::query(
        r#"UPDATE "CustomNotificationChannel" AS "channel"
           SET ("transport", "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "secret") = (
               SELECT "transport", "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "secret"
               FROM jsonb_populate_record("channel", $2))
           WHERE "_id" = $1"#,
    )
    .bind(world.channel)
    .bind(&settings)
    .execute(&world.pool)
    .await?;

    let of_channel =
        json!({ "customNotificationChannelId": world.channel, "projectId": world.project });
    let instance = "/api/custom-notification-channel/instance/test";
    for (uri, jwt, body) in [
        (
            "/api/custom-notification-channel/test",
            &world.olga_jwt,
            &of_channel,
        ),
        (instance, &world.admin_jwt, &of_channel),
        (instance, &world.admin_jwt, &settings),
    ] {
        let (status, answer) = world.post(&app, uri, jwt, body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        assert_eq!(answer["ok"], json!(true), "{uri}: {answer}");
    }
    let tests = broker.published(3).await;
    assert_eq!(tests.len(), 3, "{tests:?}");
    for test in &tests {
        assert_eq!(test.user_property("X-OneUptime-Event"), Some("test"));
        assert!(test.is_signed_with("the pager app's secret"), "{test:?}");
        assert_eq!((test.version, test.qos), (5, 2), "{test:?}");
    }
    assert_eq!(tests[0].topic, format!("pages/{}", world.olga));
    Ok(())
}

/// A person's own test is sent in their project: none goes out while an admin of the server has
/// it blocked, and the answer says so (#17186).
#[tokio::test]
async fn nobody_tests_a_channel_in_a_blocked_project() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(world.project)
        .execute(&world.pool)
        .await?;
    let app = world.app(Arc::new(CustomChannelsLicensed));
    let body = json!({ "customNotificationChannelId": world.channel, "projectId": world.project });
    let uri = "/api/custom-notification-channel/test";
    let (status, answer) = world.post(&app, uri, &world.olga_jwt, body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({
            "ok": false,
            "responseStatusCode": 403,
            "statusMessage": "Custom Channel not sent: This project has been blocked. Please contact your administrator.",
        })
    );
    assert_eq!(world.delivery_health().await?, None);
    Ok(())
}

/// Olga is on call for the project's only policy, which an enabled incident rule runs, and has
/// no way to be reached but the channel that pages everyone: a policy pages somebody only while
/// custom channels are active (Node's welcome checklist read readiness, which counts no custom
/// channel while they are not).
#[tokio::test]
async fn a_policy_pages_somebody_through_a_custom_channel_only_while_custom_channels_are_active(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let pool = &world.pool;
    let project = world.project;
    let team = written(
        pool,
        "Team",
        json!({ "projectId": project, "name": "Responders", "slug": "responders" }),
    )
    .await?;
    written(
        pool,
        "TeamMember",
        json!({
            "projectId": project, "teamId": team, "userId": world.olga,
            "hasAcceptedInvitation": true,
        }),
    )
    .await?;
    let policy = written(
        pool,
        "OnCallDutyPolicy",
        json!({ "projectId": project, "name": "Payments", "slug": "payments" }),
    )
    .await?;
    let level = written(
        pool,
        "OnCallDutyPolicyEscalationRule",
        json!({
            "projectId": project, "onCallDutyPolicyId": policy, "name": "Level 1", "order": 1,
        }),
    )
    .await?;
    written(
        pool,
        "OnCallDutyPolicyEscalationRuleUser",
        json!({
            "projectId": project, "onCallDutyPolicyId": policy,
            "onCallDutyPolicyEscalationRuleId": level, "userId": world.olga,
        }),
    )
    .await?;
    let rule = written(
        pool,
        "IncidentOnCallRule",
        json!({ "projectId": project, "name": "Every incident", "isEnabled": true }),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId")
           VALUES ($1, $2)"#,
    )
    .bind(rule)
    .bind(policy)
    .execute(pool)
    .await?;

    // As the checklist asks: the policies that something runs, and of On-Call Readiness whether
    // a page of theirs reaches somebody.
    let store = PgCoreStore::new(pool.clone());
    let policies = store.list_policies_that_run(&project.to_string()).await?;
    assert_eq!(policies, [policy]);
    let licenses: [(Arc<dyn EnterpriseFeatures>, bool); 3] = [
        (Arc::new(CustomChannelsLicensed), true),
        (Arc::new(LicenseWithoutCustomChannels), false),
        (Arc::new(CommunityEditionFeatures), false),
    ];
    for (features, is_reached) in licenses {
        let milestones = Arc::new(ou_db_pg::milestones::ProjectMilestones::new(
            pool.clone(),
            ou_db_pg::AccessChangeRelay::new(),
            None,
        ));
        let store = ou_domain_incidents::pg::PgOnCallStore::for_server(
            pool.clone(),
            String::new(),
            None,
            milestones,
        )
        .with_enterprise_features(Arc::clone(&features));
        let readiness = ou_domain_incidents::readiness::DomainPagingMethods::new(Arc::new(store));
        let reaches = ou_notifications::paging_methods::PagingMethods::reaches_somebody(
            &readiness, project, &policies,
        );
        assert_eq!(reaches.await?, is_reached, "{features:?}");
    }
    Ok(())
}
