//! Product feedback (#14411, Node's `ProductFeedbackAPI` and
//! `ProductFeedbackService`), through the router on a live PostgreSQL: the
//! answers kept in `ProductFeedback` with nothing but their own fields, the
//! questions written down on the person's `User` record, the switches and
//! Help and Support's choice read from `GlobalConfig`, Give feedback emailed
//! through the server's mail to a transport that keeps what it is handed, and
//! the master admins' list, summary and delete.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::product_feedback::{
    PRODUCT_FEEDBACK_ANSWER_NOT_FOUND_MESSAGE, PRODUCT_FEEDBACK_OFF_MESSAGE,
    PRODUCT_FEEDBACK_TOO_MANY_MESSAGE, SIGN_IN_AS_YOURSELF_MESSAGE,
};
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, EnterpriseFeatures, HELP_AND_SUPPORT_FEATURE,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyError = Box<dyn std::error::Error>;

const JWT_SECRET: &str = "product-feedback-pg-secret";
const SECRET: &str = "product-feedback-pg-encryption";

// ---------------------------------------------------------------------------
// Mail that is kept, not sent
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Outbox(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct Keeping(Arc<Outbox>);

#[async_trait]
impl MailTransport for Keeping {
    fn provider_name(&self) -> &'static str {
        "Keeping"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Keeping {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Keeping(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Keeping(Arc::clone(&self.0)))
    }
}

/// The server's mail, set up to send through SMTP, kept in `outbox` instead.
fn keeping_mail(pool: &PgPool, outbox: &Arc<Outbox>) -> Arc<MailService> {
    let store = PgEmailStore::new(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )));
    Arc::new(MailService::new(
        Arc::new(store),
        Arc::new(Keeping(Arc::clone(outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ))
}

/// What an Enterprise server whose license covers Help and Support answers.
#[derive(Debug)]
struct HelpAndSupportActive;

impl EnterpriseFeatures for HelpAndSupportActive {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == HELP_AND_SUPPORT_FEATURE
    }
}

// ---------------------------------------------------------------------------
// The world
// ---------------------------------------------------------------------------

/// Who a request is sent as.
#[derive(Debug, Clone, Copy)]
enum As<'a> {
    Nobody,
    Session(&'a str),
    ApiKey(Uuid),
}

struct World {
    pool: PgPool,
    app: Router,
    outbox: Arc<Outbox>,
    project_id: Uuid,
    /// A project nobody here is a member of.
    elsewhere: Uuid,
    alice: Uuid,
    alice_jwt: String,
    bob: Uuid,
    bob_jwt: String,
    admin_jwt: String,
    api_key: Uuid,
}

/// The server's settings, as a master admin saved them.
async fn set_global_config(pool: &PgPool, assignments: &str) -> Result<(), AnyError> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "GlobalConfig" SET {assignments} WHERE "_id" = $1"#
    )))
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

/// A project with Alice (a member, her address proved) and Bob (a member, his
/// not), a master admin, and a project API key; the server's mail kept in
/// the world's outbox. `customize` changes the server's state before it serves.
async fn world_with(
    pool: PgPool,
    customize: impl FnOnce(&mut CoreDomainState),
) -> Result<World, AnyError> {
    let project_id = Uuid::new_v4();
    let elsewhere = Uuid::new_v4();
    for (id, name) in [
        (project_id, "Acme Production"),
        (elsewhere, "Somewhere Else"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 1, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(name)
        .bind(format!("project-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    let (alice, bob, admin) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, email, name, verified) in [
        (alice, "alice@acme.test", "Alice Lovelace", true),
        (bob, "bob@acme.test", "", false),
        (admin, "admin@acme.test", "Ada Admin", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, NULLIF($3, ''), $4, $5, 1, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(email)
        .bind(name)
        .bind(format!("user-{}", id.simple()))
        .bind(verified)
        .execute(&pool)
        .await?;
    }
    // The server can send email: through SMTP, to the outbox.
    set_global_config(
        &pool,
        r#""emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.example.com', "smtpPort" = 587,
           "smtpFromEmail" = 'alerts@example.com', "smtpFromName" = 'OneUptime'"#,
    )
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    for id in [project_id, elsewhere] {
        resolver.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let member = UserTenantAccessPermission {
        is_sso_sign_in_awaited: false,
        permissions: vec![UserPermission::allow("ProjectMember")],
    };
    for id in [alice, bob] {
        resolver.set_user_global_permissions(
            id.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            id.to_string(),
            project_id.to_string(),
            member.clone(),
            Vec::new(),
        );
    }
    let api_key = Uuid::new_v4();
    resolver.add_project_api_key(
        api_key,
        project_id.to_string(),
        Uuid::new_v4().to_string(),
        "Terraform",
        member,
        false,
    );
    let jwt = |id: Uuid, is_master_admin: bool| {
        resolver.sign_user_jwt(&UserSessionClaims {
            user_id: id.to_string(),
            is_master_admin,
            session_id: None,
            exp: None,
        })
    };
    let (alice_jwt, bob_jwt, admin_jwt) = (jwt(alice, false)?, jwt(bob, false)?, jwt(admin, true)?);

    let outbox = Arc::new(Outbox::default());
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver.clone(),
        Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(SECRET)),
    );
    // A self-hosted server, unless a test says it is OneUptime Cloud.
    state.config.billing_enabled = false;
    state.mail = Some(keeping_mail(&pool, &outbox));
    customize(&mut state);
    Ok(World {
        pool,
        app: build_router(Arc::new(state)),
        outbox,
        project_id,
        elsewhere,
        alice,
        alice_jwt,
        bob,
        bob_jwt,
        admin_jwt,
        api_key,
    })
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    world_with(pool, |_| {}).await
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    who: As<'_>,
    project_id: Option<Uuid>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), AnyError> {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(project_id) = project_id {
        request = request.header(HEADER_PROJECT_ID, project_id.to_string());
    }
    match who {
        As::Nobody => {}
        As::Session(jwt) => request = request.header("cookie", format!("user-token={jwt}")),
        As::ApiKey(key) => request = request.header("apikey", key.to_string()),
    }
    let body = match body {
        Some(payload) => {
            request = request.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&payload)?)
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(request.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

/// The answers kept, by kind, then oldest first: `(kind, topic, score,
/// isPositive, details, page, productVersion)`.
#[allow(clippy::type_complexity)]
async fn answers(
    pool: &PgPool,
) -> Result<
    Vec<(
        String,
        Option<String>,
        Option<i16>,
        Option<bool>,
        Option<String>,
        Option<String>,
        Option<String>,
    )>,
    AnyError,
> {
    let rows = sqlx::query(
        r#"SELECT "kind", "topic", "score", "isPositive", "details", "page", "productVersion"
           FROM "ProductFeedback" ORDER BY "kind", "createdAt", "_id""#,
    )
    .fetch_all(pool)
    .await?;
    let mut kept = Vec::new();
    for row in rows {
        kept.push((
            row.try_get("kind")?,
            row.try_get("topic")?,
            row.try_get("score")?,
            row.try_get("isPositive")?,
            row.try_get("details")?,
            row.try_get("page")?,
            row.try_get("productVersion")?,
        ));
    }
    Ok(kept)
}

async fn count_answers(pool: &PgPool) -> Result<i64, AnyError> {
    Ok(
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ProductFeedback""#)
            .fetch_one(pool)
            .await?,
    )
}

/// What the person's record says they were asked.
async fn asked(pool: &PgPool, user_id: Uuid) -> Result<Value, AnyError> {
    let asked: Option<Value> =
        sqlx::query_scalar(r#"SELECT "feedbackQuestionsAsked" FROM "User" WHERE "_id" = $1"#)
            .bind(user_id)
            .fetch_one(pool)
            .await?;
    Ok(asked.unwrap_or(Value::Null))
}

/// The email the outbox holds, waiting for it: Give feedback is sent after
/// the answer.
async fn sent_mail(outbox: &Outbox, count: usize) -> Vec<EmailMessage> {
    for _ in 0..200 {
        if outbox.0.lock().len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    outbox.0.lock().clone()
}

// ---------------------------------------------------------------------------
// GET /api/product-feedback/settings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_person_reads_whether_the_server_asks_them_and_where_give_feedback_goes() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let settings = "/api/product-feedback/settings";

    // No project is needed: the switches are the server's and the person's.
    let (status, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.alice_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "isOn": true,
            "isAskingMe": true,
            "giveFeedbackGoesTo": "server_admins",
            "isGiveFeedbackOffered": true,
        })
    );

    // A person who switched questions off is not asked; an admin address emails Give feedback.
    sqlx::query(r#"UPDATE "User" SET "disableFeedbackQuestions" = TRUE WHERE "_id" = $1"#)
        .bind(w.alice)
        .execute(&w.pool)
        .await?;
    set_global_config(&w.pool, r#""adminNotificationEmail" = 'ops@acme.test'"#).await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        None,
    )
    .await?;
    assert_eq!(body["isAskingMe"], false);
    assert_eq!(body["giveFeedbackGoesTo"], "server_admins_by_email");
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.bob_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(body["isAskingMe"], true);

    // A master admin switched feedback off: nothing is asked or offered.
    set_global_config(&w.pool, r#""disableProductFeedback" = TRUE"#).await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.bob_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(
        body,
        json!({
            "isOn": false,
            "isAskingMe": false,
            "giveFeedbackGoesTo": "server_admins_by_email",
            "isGiveFeedbackOffered": false,
        })
    );

    // On the Community Edition, Help and Support's choice counts for nothing.
    set_global_config(
        &w.pool,
        r#""disableProductFeedback" = FALSE,
           "helpAndSupport" = '{"giveFeedback": {"choice": "link", "value": "https://desk.acme.test/feedback"}}'"#,
    )
    .await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.bob_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(body["giveFeedbackGoesTo"], "server_admins_by_email");
    assert_eq!(body.get("giveFeedbackUrl"), None);

    // An expired session is a 401, so the browser refreshes it; an API key is no person.
    let (status, body) = send(&w.app, Method::GET, settings, As::Nobody, None, None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    let (status, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::ApiKey(w.api_key),
        Some(w.project_id),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["message"], SIGN_IN_AS_YOURSELF_MESSAGE);
    Ok(())
}

#[tokio::test]
async fn give_feedback_goes_where_a_master_admin_sent_it_on_help_and_support() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world_with(pool, |state| {
        state.enterprise_features = Arc::new(HelpAndSupportActive);
    })
    .await?;
    let settings = "/api/product-feedback/settings";
    let help = |choice: &str| format!(r#""helpAndSupport" = '{{"giveFeedback": {choice}}}'"#);

    // To a page of the server's own: offered with its page, and taken nowhere here.
    set_global_config(
        &w.pool,
        &help(r#"{"choice": "link", "value": "https://desk.acme.test/feedback"}"#),
    )
    .await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.alice_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(
        body,
        json!({
            "isOn": true,
            "isAskingMe": true,
            "giveFeedbackGoesTo": "support_page",
            "isGiveFeedbackOffered": true,
            "giveFeedbackUrl": "https://desk.acme.test/feedback",
        })
    );
    let give = json!({ "kind": "general", "topic": "idea", "details": "Let me copy an SLO." });
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(give.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "This server does not take Give feedback here. Open Help to see where to send it."
    );
    assert_eq!(count_answers(&w.pool).await?, 0);
    // The other kinds of answer are kept whatever Give feedback's destination.
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(json!({ "kind": "explanation", "topic": "term.criteria", "isPositive": true })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(count_answers(&w.pool).await?, 1);

    // Hidden: not offered, not taken.
    set_global_config(&w.pool, &help(r#"{"choice": "hidden"}"#)).await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.alice_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(body["isGiveFeedbackOffered"], false);
    assert_eq!(body["giveFeedbackGoesTo"], "server_admins");
    let (status, _) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(give.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // An unsafe page written straight into the database is never offered.
    set_global_config(
        &w.pool,
        &help(r#"{"choice": "link", "value": "javascript:alert(1)"}"#),
    )
    .await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.alice_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(body["giveFeedbackGoesTo"], "server_admins");
    assert_eq!(body.get("giveFeedbackUrl"), None);

    // To an address of the server's own, while it can send email: offered,
    // named, and emailed there, the person copied.
    set_global_config(
        &w.pool,
        &format!(
            r#""adminNotificationEmail" = 'ops@acme.test', {}"#,
            help(r#"{"choice": "email", "value": "Support-Team@Acme.test"}"#)
        ),
    )
    .await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.alice_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(body["giveFeedbackGoesTo"], "support_team_by_email");
    assert_eq!(body["isGiveFeedbackOffered"], true);
    assert_eq!(body["giveFeedbackTo"], "support-team@acme.test");
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(give.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["isEmailed"], true);
    let mail = sent_mail(&w.outbox, 1).await;
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].to, "support-team@acme.test");
    assert_eq!(mail[0].reply_to.as_deref(), Some("alice@acme.test"));

    // While the server cannot send email, an address of its own is not offered.
    set_global_config(&w.pool, r#""emailServerType" = NULL, "smtpHost" = NULL"#).await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        settings,
        As::Session(&w.alice_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(body["isGiveFeedbackOffered"], false);
    assert_eq!(body["giveFeedbackGoesTo"], "support_team_by_email");
    let (status, _) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(give),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

// ---------------------------------------------------------------------------
// POST /api/product-feedback/ask
// ---------------------------------------------------------------------------

/// Puts the project's incidents and alerts in the state named.
async fn incident_and_alert(pool: &PgPool, project_id: Uuid) -> Result<[Uuid; 5], AnyError> {
    let (open, resolved, closed) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, name, order, is_resolved) in [
        (open, "Identified", 1, false),
        (resolved, "Resolved", 3, true),
        // Placed after Resolved: resolved, though not flagged so.
        (closed, "Closed", 4, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $3, '#000000', $4, $5, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order as i16)
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', 'critical', '#dc2626', 1, NOW(), NOW(), 1)"#,
    )
    .bind(severity)
    .bind(project_id)
    .execute(pool)
    .await?;
    let incident = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'API down', 'api-down', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(incident)
    .bind(project_id)
    .bind(closed)
    .bind(severity)
    .execute(pool)
    .await?;
    let (alert_open, alert_resolved) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name, order, is_resolved) in [
        (alert_open, "Firing", 1, false),
        (alert_resolved, "Resolved", 2, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, '#000000', $4, $5, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order as i16)
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }
    let alert_severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'High', 'high', '#dc2626', 1, NOW(), NOW(), 1)"#,
    )
    .bind(alert_severity)
    .bind(project_id)
    .execute(pool)
    .await?;
    let alert = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'CPU high', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(alert)
    .bind(project_id)
    .bind(alert_resolved)
    .bind(alert_severity)
    .execute(pool)
    .await?;
    Ok([incident, open, alert, alert_open, alert_resolved])
}

#[tokio::test]
async fn a_question_is_asked_once_at_most_one_a_week_and_never_during_an_open_incident_or_alert(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let ask = "/api/product-feedback/ask";
    let question = |key: &str| Some(json!({ "question": key }));

    // A person never asked is asked, and the question is written down on their record.
    let (status, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        question("setup_flow:website_down"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "ask": true, "reason": "ask" }));
    let record = asked(&w.pool, w.alice).await?;
    let when = record["setup_flow:website_down"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(when.ends_with('Z') && when.len() == 24, "{record}");

    // Asked before: not again, on any device; another this week waits.
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.alice_jwt),
        None,
        question("setup_flow:website_down"),
    )
    .await?;
    assert_eq!(body, json!({ "ask": false, "reason": "already_asked" }));
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.alice_jwt),
        None,
        question("setup_flow:on_call"),
    )
    .await?;
    assert_eq!(body, json!({ "ask": false, "reason": "asked_recently" }));
    assert_eq!(asked(&w.pool, w.alice).await?, record);

    // Eight days on, the project's incidents and alerts are read: an open one waits.
    sqlx::query(
        r#"UPDATE "User" SET "feedbackQuestionsAsked" = jsonb_build_object('setup_flow:website_down', to_char((now() - interval '8 days') AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
           WHERE "_id" = $1"#,
    )
    .bind(w.alice)
    .execute(&w.pool)
    .await?;
    let [incident, open, alert, alert_open, alert_resolved] =
        incident_and_alert(&w.pool, w.project_id).await?;
    let check_in = format!("check_in:{}", w.project_id);
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(incident)
        .bind(open)
        .execute(&w.pool)
        .await?;
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        question(&check_in),
    )
    .await?;
    assert_eq!(body, json!({ "ask": false, "reason": "incident_open" }));
    // A deleted incident is none; an open alert is one too.
    sqlx::query(r#"UPDATE "Incident" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(incident)
        .execute(&w.pool)
        .await?;
    sqlx::query(r#"UPDATE "Alert" SET "currentAlertStateId" = $2 WHERE "_id" = $1"#)
        .bind(alert)
        .bind(alert_open)
        .execute(&w.pool)
        .await?;
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        question(&check_in),
    )
    .await?;
    assert_eq!(body, json!({ "ask": false, "reason": "incident_open" }));
    // A project the person is not a member of is no project: its incidents are not read.
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.bob_jwt),
        Some(w.elsewhere),
        question(&check_in),
    )
    .await?;
    assert_eq!(body, json!({ "ask": true, "reason": "ask" }));
    // Nothing open: asked.
    sqlx::query(r#"UPDATE "Alert" SET "currentAlertStateId" = $2 WHERE "_id" = $1"#)
        .bind(alert)
        .bind(alert_resolved)
        .execute(&w.pool)
        .await?;
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        question(&check_in),
    )
    .await?;
    assert_eq!(body, json!({ "ask": true, "reason": "ask" }));
    let record = asked(&w.pool, w.alice).await?;
    assert!(record.get(&check_in).is_some(), "{record}");
    assert!(record.get("setup_flow:website_down").is_some(), "{record}");

    // Only the questions OneUptime asks may be asked about.
    for refused in [
        json!({}),
        json!({ "question": "general:help" }),
        json!({ "question": "setup_flow:Website Down" }),
        json!({ "question": 42 }),
    ] {
        let (status, body) = send(
            &w.app,
            Method::POST,
            ask,
            As::Session(&w.bob_jwt),
            None,
            Some(refused),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["message"],
            "Name the question as setup_flow:<setup> or check_in:<project>, then ask again."
        );
    }

    // A person who switched questions off, and a server whose admins did.
    sqlx::query(r#"UPDATE "User" SET "disableFeedbackQuestions" = TRUE WHERE "_id" = $1"#)
        .bind(w.bob)
        .execute(&w.pool)
        .await?;
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.bob_jwt),
        None,
        question("setup_flow:telemetry"),
    )
    .await?;
    assert_eq!(body, json!({ "ask": false, "reason": "person_off" }));
    set_global_config(&w.pool, r#""disableProductFeedback" = TRUE"#).await?;
    let (_, body) = send(
        &w.app,
        Method::POST,
        ask,
        As::Session(&w.bob_jwt),
        None,
        question("setup_flow:telemetry"),
    )
    .await?;
    assert_eq!(body, json!({ "ask": false, "reason": "server_off" }));

    let (status, _) = send(
        &w.app,
        Method::POST,
        ask,
        As::Nobody,
        None,
        question("setup_flow:telemetry"),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

// ---------------------------------------------------------------------------
// POST /api/product-feedback and /details
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_answer_is_kept_with_its_own_fields_and_words_are_added_to_a_fresh_one() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let post = |body: Value| {
        send(
            &w.app,
            Method::POST,
            "/api/product-feedback",
            As::Session(&w.alice_jwt),
            Some(w.project_id),
            Some(body),
        )
    };

    let (status, body) = post(json!({
        "kind": "setup_flow",
        "topic": "website_down",
        "score": 2,
        "page": format!("/dashboard/{}/monitors/42?tab=2", w.project_id),
        "version": "14.3.0",
        "userId": w.alice.to_string(),
        "email": "alice@acme.test",
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let setup = body["answerId"].as_str().unwrap_or_default().to_string();
    assert!(Uuid::parse_str(&setup).is_ok(), "{body}");
    assert_eq!(
        body.as_object().map(|answer| answer.len()),
        Some(1),
        "{body}"
    );
    assert_eq!(
        answers(&w.pool).await?,
        vec![(
            "setup_flow".to_string(),
            Some("website_down".to_string()),
            Some(2),
            None,
            None,
            Some("/dashboard/:id/monitors/:id".to_string()),
            Some("14.3.0".to_string()),
        )]
    );
    let actor: Option<String> =
        sqlx::query_scalar(r#"SELECT "createdByActorType" FROM "ProductFeedback""#)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(actor.as_deref(), Some("System"));

    // Something that is not an answer says what to send, and nothing is kept.
    let (status, body) =
        post(json!({ "kind": "setup_flow", "topic": "website_down", "score": 9 })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "Set score to a whole number from 1 to 5, then send the answer again."
    );
    let (status, body) = post(json!({ "kind": "docs_page", "topic": "monitor" })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(count_answers(&w.pool).await?, 1);

    // The words written after a one-click answer are added to it, once.
    let details = "/api/product-feedback/details";
    let add = |answer_id: &str, words: Value| {
        send(
            &w.app,
            Method::POST,
            details,
            As::Session(&w.alice_jwt),
            None,
            Some(json!({ "answerId": answer_id, "details": words })),
        )
    };
    let (status, body) = add(&setup, json!("  I could not find the probe list.  ")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "added": true }));
    assert_eq!(
        answers(&w.pool).await?[0].4.as_deref(),
        Some("I could not find the probe list.")
    );
    let (_, body) = add(&setup, json!("Again.")).await?;
    assert_eq!(body, json!({ "added": false }));

    // Never to a thumb, nor to an answer an hour old, nor to one that is not there.
    let (_, body) =
        post(json!({ "kind": "explanation", "topic": "term.criteria", "isPositive": false }))
            .await?;
    let thumb = body["answerId"].as_str().unwrap_or_default().to_string();
    assert_eq!(
        add(&thumb, json!("Words.")).await?.1,
        json!({ "added": false })
    );
    let (_, body) = post(json!({ "kind": "check_in", "isPositive": false })).await?;
    let check_in = body["answerId"].as_str().unwrap_or_default().to_string();
    sqlx::query(r#"UPDATE "ProductFeedback" SET "createdAt" = NOW() - INTERVAL '61 minutes' WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&check_in)?)
        .execute(&w.pool)
        .await?;
    assert_eq!(
        add(&check_in, json!("Words.")).await?.1,
        json!({ "added": false })
    );
    assert_eq!(
        add(&Uuid::new_v4().to_string(), json!("Words.")).await?.1,
        json!({ "added": false })
    );
    let kept = answers(&w.pool).await?;
    assert_eq!(
        (kept[1].0.as_str(), kept[1].4.as_deref()),
        ("explanation", None)
    );
    assert_eq!(
        (
            kept[0].0.as_str(),
            kept[0].1.as_deref(),
            kept[0].4.as_deref()
        ),
        ("check_in", Some("first_week"), None)
    );

    // An id that is not one, or no words, is a 400.
    let (status, body) = add("not-an-id", json!("Words.")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Send the answerId the answer came back with, then send the words again."
    );
    let (status, body) = add(&setup, json!("   ")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Write what got in the way, then send it again."
    );

    // An API key cannot give feedback.
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::ApiKey(w.api_key),
        Some(w.project_id),
        Some(json!({ "kind": "check_in", "isPositive": true })),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(count_answers(&w.pool).await?, 3);
    Ok(())
}

#[tokio::test]
async fn no_answer_is_kept_while_feedback_is_off_nor_past_the_hours_answers() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let thumb =
        json!({ "kind": "explanation", "topic": "how_oneuptime_works", "isPositive": true });

    set_global_config(&w.pool, r#""disableProductFeedback" = TRUE"#).await?;
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(thumb.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["message"], PRODUCT_FEEDBACK_OFF_MESSAGE);
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback/details",
        As::Session(&w.alice_jwt),
        None,
        Some(json!({ "answerId": Uuid::new_v4().to_string(), "details": "Words." })),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(count_answers(&w.pool).await?, 0);

    // One person cannot fill the table: past the hour's limit the answer is refused.
    set_global_config(&w.pool, r#""disableProductFeedback" = FALSE"#).await?;
    for _ in 0..30 {
        let (status, body) = send(
            &w.app,
            Method::POST,
            "/api/product-feedback",
            As::Session(&w.alice_jwt),
            None,
            Some(thumb.clone()),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(thumb.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], PRODUCT_FEEDBACK_TOO_MANY_MESSAGE);
    assert_eq!(count_answers(&w.pool).await?, 30);
    // Somebody else still may.
    let (status, _) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.bob_jwt),
        None,
        Some(thumb),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn give_feedback_is_kept_then_emailed_to_the_team_with_the_person_copied() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let give = |category: &str, details: &str| {
        json!({
            "kind": "general",
            "topic": category,
            "details": details,
            "page": "/dashboard/:projectId/slos",
            "version": "14.3.0",
        })
    };

    // A self-hosted server with no Admin Notification Email: kept, never emailed.
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        Some(give("broken", "The SLO page shows no budget.")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["isEmailed"], false);
    assert_eq!(body["copyTo"], Value::Null);
    assert!(body["answerId"].is_string());
    assert_eq!(count_answers(&w.pool).await?, 1);

    // With one: kept, then emailed to the admins, the person copied and replied to.
    set_global_config(&w.pool, r#""adminNotificationEmail" = 'Ops@Acme.test'"#).await?;
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        Some(give(
            "confusing",
            "\n  Where do I set the <paging> order?  \nSecond line & more.",
        )),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["isEmailed"], true);
    assert_eq!(body["copyTo"], "alice@acme.test");
    let mail = sent_mail(&w.outbox, 1).await;
    assert_eq!(mail.len(), 1, "{mail:?}");
    let email = &mail[0];
    assert_eq!(email.to, "ops@acme.test");
    assert_eq!(email.cc, vec!["alice@acme.test".to_string()]);
    assert_eq!(email.reply_to.as_deref(), Some("alice@acme.test"));
    assert_eq!(
        email.subject,
        "Feedback (Confusing): Where do I set the <paging> order?"
    );
    for words in [
        "Feedback from Alice Lovelace",
        "Acme Production",
        &w.project_id.to_string(),
        "/dashboard/:projectId/slos",
        "14.3.0",
        "Where do I set the &lt;paging&gt; order?",
        "Second line &amp; more.",
    ] {
        assert!(email.html.contains(words), "{words} not in {}", email.html);
    }
    let kept = answers(&w.pool).await?;
    assert_eq!(kept[1].1.as_deref(), Some("confusing"));
    // The row names nobody: the email, sent by the server, is what names the person.
    let row = serde_json::to_string(&format!("{:?}", kept[1]))?;
    assert!(!row.contains("alice"), "{row}");

    // A project the person is not a member of is never named; an address
    // they never proved is no copy.
    let (_, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.bob_jwt),
        Some(w.elsewhere),
        Some(give("idea", "Let me copy an SLO.")),
    )
    .await?;
    assert_eq!(body["isEmailed"], true);
    assert_eq!(body["copyTo"], Value::Null);
    let mail = sent_mail(&w.outbox, 2).await;
    assert_eq!(mail.len(), 2);
    assert!(mail[1].cc.is_empty());
    assert_eq!(mail[1].reply_to, None);
    assert!(
        mail[1].html.contains("Feedback from bob@acme.test"),
        "{}",
        mail[1].html
    );
    assert!(!mail[1].html.contains("Somewhere Else"), "{}", mail[1].html);

    // An answer to a question OneUptime asks is never emailed.
    let (_, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        Some(json!({ "kind": "check_in", "isPositive": true, "details": "All set." })),
    )
    .await?;
    assert_eq!(body.get("isEmailed"), None);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.outbox.0.lock().len(), 2);

    // A person has at most five emailed an hour; past them, kept and not emailed.
    // Alice has had one emailed: four more, then no more this hour.
    for sent in 2..=5 {
        let (_, body) = send(
            &w.app,
            Method::POST,
            "/api/product-feedback",
            As::Session(&w.alice_jwt),
            None,
            Some(give("other", &format!("Note {sent}."))),
        )
        .await?;
        assert_eq!(body["isEmailed"], true, "{sent}");
    }
    let (_, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        None,
        Some(give("other", "One more.")),
    )
    .await?;
    assert_eq!(body["isEmailed"], false);
    assert_eq!(body["copyTo"], Value::Null);
    // Five of Alice's and Bob's one; the answer past the hour's emails is still kept.
    assert_eq!(sent_mail(&w.outbox, 6).await.len(), 6);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.outbox.0.lock().len(), 6);
    assert_eq!(count_answers(&w.pool).await?, 9);
    Ok(())
}

#[tokio::test]
async fn on_oneuptime_cloud_give_feedback_goes_to_the_oneuptime_team() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world_with(pool, |state| state.config.billing_enabled = true).await?;
    set_global_config(&w.pool, r#""adminNotificationEmail" = 'ops@acme.test'"#).await?;
    let (_, body) = send(
        &w.app,
        Method::GET,
        "/api/product-feedback/settings",
        As::Session(&w.alice_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(body["giveFeedbackGoesTo"], "oneuptime_team");
    let (status, body) = send(
        &w.app,
        Method::POST,
        "/api/product-feedback",
        As::Session(&w.alice_jwt),
        Some(w.project_id),
        Some(json!({ "kind": "general", "topic": "idea", "details": "Dark mode." })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mail = sent_mail(&w.outbox, 1).await;
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].to, "support@oneuptime.com");
    Ok(())
}

// ---------------------------------------------------------------------------
// The master admins' routes
// ---------------------------------------------------------------------------

/// Keeps an answer as given `minutes_ago`, as the routes or the docs keep them.
#[allow(clippy::too_many_arguments)]
async fn keep(
    pool: &PgPool,
    kind: &str,
    topic: &str,
    score: Option<i16>,
    is_positive: Option<bool>,
    details: Option<&str>,
    reason: Option<&str>,
    minutes_ago: i64,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProductFeedback" ("_id", "kind", "topic", "score", "isPositive", "details", "reason", "page", "productVersion", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, '/dashboard/:projectId/home', '14.3.0', 1, NOW() - make_interval(mins => $8::int), NOW())"#,
    )
    .bind(id)
    .bind(kind)
    .bind(topic)
    .bind(score)
    .bind(is_positive)
    .bind(details)
    .bind(reason)
    .bind(minutes_ago as i32)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The Admin Dashboard's list, asked with `query` by the master admin.
async fn list(w: &World, query: &str) -> Result<(StatusCode, Value), AnyError> {
    let uri = format!("/api/product-feedback/admin/list?{query}");
    send(
        &w.app,
        Method::GET,
        &uri,
        As::Session(&w.admin_jwt),
        None,
        None,
    )
    .await
}

/// A master admin's delete of the answer `id`.
async fn delete(w: &World, id: &str) -> Result<(StatusCode, Value), AnyError> {
    let uri = format!("/api/product-feedback/admin/answer/{id}");
    send(
        &w.app,
        Method::DELETE,
        &uri,
        As::Session(&w.admin_jwt),
        None,
        None,
    )
    .await
}

#[tokio::test]
async fn master_admins_list_sum_up_and_delete_the_answers() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let hard = keep(
        &w.pool,
        "setup_flow",
        "website_down",
        Some(1),
        None,
        Some("No probe in my region."),
        None,
        50,
    )
    .await?;
    keep(
        &w.pool,
        "setup_flow",
        "website_down",
        Some(4),
        None,
        None,
        None,
        40,
    )
    .await?;
    keep(
        &w.pool,
        "setup_flow",
        "on_call",
        Some(5),
        None,
        None,
        None,
        30,
    )
    .await?;
    let broken = keep(
        &w.pool,
        "general",
        "broken",
        None,
        None,
        Some("The 100% SLO page shows no budget."),
        None,
        20,
    )
    .await?;
    keep(
        &w.pool,
        "explanation",
        "term.criteria",
        None,
        Some(false),
        None,
        None,
        10,
    )
    .await?;
    keep(
        &w.pool,
        "docs_page",
        "monitor/website-monitor",
        None,
        Some(false),
        None,
        Some("missing"),
        5,
    )
    .await?;
    keep(
        &w.pool,
        "docs_page",
        "monitor/website-monitor",
        None,
        Some(true),
        None,
        None,
        4,
    )
    .await?;
    // Older than the summary's 90 days: listed, not summed up.
    keep(
        &w.pool,
        "check_in",
        "first_week",
        None,
        Some(true),
        None,
        None,
        100 * 24 * 60,
    )
    .await?;

    // Ask AI's thumbs: two up, two down, one of them reading logs and the docs.
    let conversation = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "AIConversation" ("_id", "projectId", "version", "createdAt", "updatedAt") VALUES ($1, $2, 1, NOW(), NOW())"#)
        .bind(conversation)
        .bind(w.project_id)
        .execute(&w.pool)
        .await?;
    for (role, content, feedback, citations, minutes_ago) in [
        ("User", "  Why is checkout slow?  ", None, Value::Null, 9),
        (
            "Assistant",
            "It reads the logs.",
            Some("Down"),
            json!([{ "toolName": "search_logs" }, { "toolName": "read_docs" }]),
            8,
        ),
        ("User", "Thanks", None, Value::Null, 7),
        ("Assistant", "Glad to help.", Some("Up"), Value::Null, 6),
        ("Assistant", "Nothing read.", Some("Down"), Value::Null, 5),
        ("Assistant", "Also fine.", Some("Up"), Value::Null, 4),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIConversationMessage" ("_id", "projectId", "conversationId", "role", "contentInMarkdown", "userFeedback", "citations", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, NOW() - make_interval(mins => $8::int), NOW() - make_interval(mins => $8::int))"#,
        )
        .bind(Uuid::new_v4())
        .bind(w.project_id)
        .bind(conversation)
        .bind(role)
        .bind(content)
        .bind(feedback)
        .bind((!citations.is_null()).then_some(citations))
        .bind(minutes_ago)
        .execute(&w.pool)
        .await?;
    }

    let admin = As::Session(&w.admin_jwt);
    // The list, newest first, with its count.
    let (status, body) = send(
        &w.app,
        Method::GET,
        "/api/product-feedback/admin/list",
        admin,
        None,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 8);
    let kinds: Vec<&str> = body["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["kind"].as_str())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "docs_page",
            "docs_page",
            "explanation",
            "general",
            "setup_flow",
            "setup_flow",
            "setup_flow",
            "check_in"
        ]
    );
    let first = &body["items"][0];
    assert_eq!(first["reason"], Value::Null);
    assert_eq!(first["isPositive"], true);
    assert_eq!(first["score"], Value::Null);
    assert_eq!(first["page"], "/dashboard/:projectId/home");
    assert_eq!(first["version"], "14.3.0");
    assert!(
        first["createdAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z')),
        "{first}"
    );
    assert_eq!(body["items"][1]["reason"], "missing");

    let (_, body) = list(&w, "kind=setup_flow&skip=1&limit=1").await?;
    assert_eq!(body["count"], 3);
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["items"][0]["topic"], "website_down");
    assert_eq!(body["items"][0]["score"], 4);
    let (_, body) = list(&w, "withDetails=true").await?;
    assert_eq!(body["count"], 2);
    let (_, body) = list(&w, "needsAttention=true").await?;
    let ids: Vec<&str> = body["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert_eq!(body["count"], 4, "{body}");
    assert!(
        ids.contains(&broken.to_string().as_str()) && ids.contains(&hard.to_string().as_str()),
        "{body}"
    );
    // A search is matched literally: its % is no wildcard.
    let (_, body) = list(&w, "search=100%25%20slo").await?;
    assert_eq!(body["count"], 1);
    assert_eq!(
        body["items"][0]["details"],
        "The 100% SLO page shows no budget."
    );
    let (_, body) = list(&w, "search=100%25%25").await?;
    assert_eq!(body["count"], 0);
    let (_, body) = list(&w, "topic=monitor/website-monitor").await?;
    assert_eq!(body["count"], 2);
    let (status, body) = list(&w, "kind=nps").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Set kind to setup_flow, general, explanation, check_in or docs_page, or leave it out for every kind, then load the list again.");
    let (status, body) = list(&w, "skip=-3").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Set skip to a whole number of 0 or more, then load the list again."
    );

    // The summary: the last 90 days by question, the docs pages, and Ask AI's thumbs.
    let (status, body) = send(
        &w.app,
        Method::GET,
        "/api/product-feedback/admin/summary",
        admin,
        None,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sinceDays"], 90);
    assert_eq!(body["retentionInDays"], 365);
    let topics: Vec<String> = body["topics"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|topic| {
            format!(
                "{}:{}",
                topic["kind"].as_str().unwrap_or_default(),
                topic["topic"].as_str().unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(
        topics,
        vec![
            "setup_flow:website_down",
            "setup_flow:on_call",
            "explanation:term.criteria",
            "general:broken"
        ]
    );
    assert_eq!(
        body["topics"][0],
        json!({
            "kind": "setup_flow", "topic": "website_down", "answers": 2, "averageScore": 2.5,
            "hardAnswers": 1, "positiveAnswers": 0, "negativeAnswers": 0, "answersWithDetails": 1,
        })
    );
    assert_eq!(
        body["docsPages"],
        json!([{
            "page": "monitor/website-monitor", "answers": 2, "helpful": 1, "notHelpful": 1,
            "reasons": [{ "reason": "missing", "answers": 1 }],
        }])
    );
    assert_eq!(body["askAi"]["helpful"], 2);
    assert_eq!(body["askAi"]["notHelpful"], 2);
    assert_eq!(
        body["askAi"]["ratedDownDrewOn"],
        json!([
            { "source": "logs", "answers": 1 },
            { "source": "docs", "answers": 1 },
            { "source": "nothing", "answers": 1 },
        ])
    );
    // On a self-hosted server, the questions behind the answers rated down.
    let questions: Vec<&str> = body["askAi"]["ratedDown"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|answer| answer["question"].as_str())
        .collect();
    assert_eq!(questions, vec!["Thanks", "Why is checkout slow?"]);

    // A master admin deletes one answer for good; a second press says it is gone.
    let (status, body) = delete(&w, &hard.to_string()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "deleted": true }));
    assert_eq!(count_answers(&w.pool).await?, 7);
    let (status, body) = delete(&w, &hard.to_string()).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["message"], PRODUCT_FEEDBACK_ANSWER_NOT_FOUND_MESSAGE);
    let (status, body) = delete(&w, "not-an-id").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "Name the answer by the id it is listed with, then delete it again."
    );
    assert_eq!(count_answers(&w.pool).await?, 7);

    // Nobody else reads or deletes them.
    for (method, uri) in [
        (Method::GET, "/api/product-feedback/admin/list".to_string()),
        (
            Method::GET,
            "/api/product-feedback/admin/summary".to_string(),
        ),
        (
            Method::DELETE,
            format!("/api/product-feedback/admin/answer/{broken}"),
        ),
    ] {
        let (status, body) = send(
            &w.app,
            method.clone(),
            &uri,
            As::Session(&w.alice_jwt),
            Some(w.project_id),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri} {body}");
        assert_eq!(
            body["message"],
            "Unauthorized: Only master admins can perform this action."
        );
        let (status, body) = send(&w.app, method.clone(), &uri, As::Nobody, None, None).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} {body}");
        let (status, _) = send(
            &w.app,
            method,
            &uri,
            As::ApiKey(w.api_key),
            Some(w.project_id),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    assert_eq!(count_answers(&w.pool).await?, 7);
    Ok(())
}

#[tokio::test]
async fn on_oneuptime_cloud_the_summary_never_shows_the_questions_rated_down() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world_with(pool, |state| state.config.billing_enabled = true).await?;
    let (status, body) = send(
        &w.app,
        Method::GET,
        "/api/product-feedback/admin/summary",
        As::Session(&w.admin_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "sinceDays": 90,
            "retentionInDays": 365,
            "topics": [],
            "docsPages": [],
            "askAi": { "helpful": 0, "notHelpful": 0, "ratedDown": null, "ratedDownDrewOn": [] },
        })
    );
    Ok(())
}
