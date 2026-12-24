//! `POST /api/status-page/test-email-report`, answered from a PostgreSQL database of the test's
//! own as Node answers it (`StatusPageAPI`, `TestSendAccess.assertMaySendTestOfSetting`,
//! `StatusPageService.sendEmailReport`): the page's report reaches the one address named - its
//! email kept in the project's email log - and no subscriber, only for someone who may switch
//! the page's reports on; and a page that sends nothing is refused, saying why.
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, resolver, send, send_json, HttpResponse,
    TestResult,
};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::{
    PermissionScope, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::caller_guard::{AUTHENTICATION_REQUIRED, NOT_AUTHORIZED_FOR_PROJECT};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::status_page_test_report::{NOT_PERMITTED_MESSAGE, STATUS_PAGE_ID_MESSAGE};
use ou_domain_platform::testing::TwinStore;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::executors::status_page_subscribers::{
    STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE,
    STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const ROUTE: &str = "/api/status-page/test-email-report";
const TARGET_EMAIL: &str = "someone@example.com";
const SUBSCRIBER_EMAIL: &str = "subscriber@example.com";

/// A request's headers: a session or an API key, and the project.
type Headers = Vec<(&'static str, &'static str)>;

/// What the route answered: its status and body.
type Answer = (StatusCode, Value);

/// The emails the server handed to its mail server.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.sent.lock().push(message.clone());
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

/// The platform's router over `pool`, sending its email to `mailbox`, and the store to seed it
/// through.
async fn platform_over(
    pool: &PgPool,
    mailbox: &Arc<Mailbox>,
) -> TestResult<(Router, Arc<TwinStore>)> {
    let config = PlatformConfig::default();
    let store = TwinStore::over(pool.clone(), &config);
    let mut state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    state.mail_service = Some(Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(ToMailbox(Arc::clone(mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.com/admin".to_owned(),
    )));
    // The server's own mail server, which the report goes out through.
    for sql in [
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version") VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#,
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587, "smtpFromEmail" = 'reports@oneuptime.com', "smtpFromName" = 'OneUptime' WHERE "_id" = $1"#,
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(Uuid::nil())
            .execute(pool)
            .await?;
    }
    Ok((common::router(Arc::new(state)), store))
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

/// The session of `user`, a member of `project` holding `rows`.
fn session_holding(
    user: &'static str,
    project: &'static str,
    rows: Vec<UserPermission>,
) -> Headers {
    let headers = member_headers(user, project, "");
    resolver().set_user_tenant_permissions(
        user,
        project,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    headers
}

fn block(permission: &str) -> UserPermission {
    UserPermission::block(permission)
}

fn labelled(
    mut row: UserPermission,
    label: &str,
    scope: Option<PermissionScope>,
) -> UserPermission {
    row.label_ids = vec![label.to_string()];
    row.scope = scope;
    row
}

fn scoped(permission: &str, scope: PermissionScope) -> UserPermission {
    UserPermission {
        scope: Some(scope),
        ..UserPermission::allow(permission)
    }
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// What the route answered: its status and body.
fn answer(response: &HttpResponse) -> TestResult<Answer> {
    Ok((response.status, response.json()?))
}

fn body_for(page: &str) -> Value {
    json!({ "statusPageId": page, "email": TARGET_EMAIL })
}

/// The emails handed to the mail server once the answer's send has had its time: those sent
/// within `wait` of the first, or none.
async fn mail_after(mailbox: &Mailbox, wait: Duration) -> Vec<EmailMessage> {
    let deadline = tokio::time::Instant::now() + wait;
    while tokio::time::Instant::now() < deadline {
        if !mailbox.sent.lock().is_empty() {
            // Anything sent beside it would be on its way by now.
            tokio::time::sleep(Duration::from_millis(500)).await;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    mailbox.sent.lock().drain(..).collect()
}

/// A project with a page whose reports are off and that sends its subscribers nothing - a test
/// report still goes - with one email subscriber, and a label on the page.
struct Seeded {
    page: String,
    page_label: String,
    other_label: String,
}

async fn seed(store: &TwinStore, project: &'static str) -> TestResult<Seeded> {
    store
        .seed_row(
            "Project",
            json!({ "_id": project, "name": "Report Project" }),
        )
        .await?;
    let page = new_id();
    store
        .seed_row(
            "StatusPage",
            json!({
                "_id": page,
                "projectId": project,
                "name": "Acme Status",
                "isReportEnabled": false,
                "sendSubscriberNotifications": false,
            }),
        )
        .await?;
    store
        .seed_row(
            "StatusPageSubscriber",
            json!({
                "projectId": project,
                "statusPageId": page,
                "subscriberEmail": SUBSCRIBER_EMAIL,
                "isUnsubscribed": false,
            }),
        )
        .await?;
    let page_label = new_id();
    let other_label = new_id();
    for (label, name) in [(&page_label, "eu"), (&other_label, "us")] {
        store
            .seed_row(
                "Label",
                json!({ "_id": label, "projectId": project, "name": name, "color": "#000000" }),
            )
            .await?;
    }
    store
        .seed_row(
            "StatusPageLabel",
            json!({ "statusPageId": page, "labelId": page_label }),
        )
        .await?;
    Ok(Seeded {
        page,
        page_label,
        other_label,
    })
}

#[tokio::test]
async fn the_report_reaches_the_address_named_and_no_subscriber() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let (router, store) = platform_over(&pool, &mailbox).await?;
    let project = leak(new_id());
    let seeded = seed(&store, project).await?;
    let editor = session_holding(
        leak(new_id()),
        project,
        vec![UserPermission::allow("StatusPageAdmin")],
    );

    let sent = send_json(
        &router,
        Method::POST,
        ROUTE,
        &editor,
        &body_for(&seeded.page),
    )
    .await?;
    assert_eq!(answer(&sent)?, (StatusCode::OK, json!({})));

    let mail = mail_after(&mailbox, Duration::from_secs(20)).await;
    assert_eq!(mail.len(), 1, "one email, to the address named: {mail:?}");
    let report = &mail[0];
    assert_eq!(report.to, TARGET_EMAIL);
    assert_eq!(report.subject, "[Report] Acme Status");
    assert!(
        report.html.contains("Acme Status"),
        "the report names its page"
    );
    assert!(
        !report.html.contains("/unsubscribe/"),
        "a test report has no unsubscribe link"
    );
    let on_oneuptime = format!("href=\"https://oneuptime.com/status-page/{}", seeded.page);
    assert!(report.html.contains(&on_oneuptime), "{}", report.html);

    // The project's email log keeps it, about the page.
    let logged: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "toEmail", "statusPageId" FROM "EmailLog" WHERE "projectId" = $1"#,
    )
    .bind(Uuid::parse_str(project)?)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        logged,
        vec![(
            TARGET_EMAIL.to_string(),
            Some(Uuid::parse_str(&seeded.page)?)
        )]
    );

    // The page is linked at its own domain now (#18866).
    let domain = new_id();
    let row = json!({
        "_id": domain,
        "projectId": project,
        "domain": "example.com",
        "domainVerificationText": "one",
        "isVerified": true,
    });
    store.seed_row("Domain", row).await?;
    let row = json!({
        "projectId": project,
        "statusPageId": seeded.page,
        "domainId": domain,
        "subdomain": "status",
        "fullDomain": "status.example.com",
        "cnameVerificationToken": "one",
        "isCnameVerified": true,
        "isSslProvisioned": true,
    });
    store.seed_row("StatusPageDomain", row).await?;

    // The address is read as Node's Email reads it.
    let shouted =
        json!({ "statusPageId": seeded.page.to_uppercase(), "email": "  SomeOne@Example.com " });
    let sent = send_json(&router, Method::POST, ROUTE, &editor, &shouted).await?;
    assert_eq!(answer(&sent)?, (StatusCode::OK, json!({})));
    let mail = mail_after(&mailbox, Duration::from_secs(20)).await;
    assert_eq!(
        mail.iter().map(|m| m.to.as_str()).collect::<Vec<_>>(),
        vec![TARGET_EMAIL]
    );
    let on_its_domain = "href=\"https://status.example.com";
    assert!(mail[0].html.contains(on_its_domain), "{}", mail[0].html);
    Ok(())
}

#[tokio::test]
async fn only_someone_who_may_switch_the_pages_reports_on_sends_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let (router, store) = platform_over(&pool, &mailbox).await?;
    let project = leak(new_id());
    let seeded = seed(&store, project).await?;
    let body = body_for(&seeded.page);

    // Owned scope counts the page's owners.
    let owner = leak(new_id());
    store
        .seed_row(
            "User",
            json!({ "_id": owner, "email": "owner@example.com", "isEmailVerified": true }),
        )
        .await?;
    store
        .seed_row(
            "StatusPageOwnerUser",
            json!({ "projectId": project, "statusPageId": seeded.page, "userId": owner }),
        )
        .await?;

    let refused = |status: StatusCode, message: &str| (status, json!({ "error": message }));
    let not_permitted = refused(StatusCode::UNPROCESSABLE_ENTITY, NOT_PERMITTED_MESSAGE);
    let cases: Vec<(&str, Headers, Answer)> = vec![
        (
            "a viewer of status pages",
            session_holding(
                leak(new_id()),
                project,
                vec![
                    UserPermission::allow("Viewer"),
                    UserPermission::allow("StatusPageViewer"),
                    UserPermission::allow("ReadProjectStatusPage"),
                ],
            ),
            not_permitted.clone(),
        ),
        (
            "a blocked edit permission alone",
            session_holding(
                leak(new_id()),
                project,
                vec![
                    UserPermission::allow("ReadProjectStatusPage"),
                    block("EditProjectStatusPage"),
                ],
            ),
            not_permitted.clone(),
        ),
        (
            "a team block over a broader role",
            session_holding(
                leak(new_id()),
                project,
                vec![
                    UserPermission::allow("ProjectMember"),
                    block("EditProjectStatusPage"),
                ],
            ),
            not_permitted.clone(),
        ),
        (
            "a block of the page's label",
            session_holding(
                leak(new_id()),
                project,
                vec![
                    UserPermission::allow("ProjectMember"),
                    labelled(block("EditProjectStatusPage"), &seeded.page_label, None),
                ],
            ),
            not_permitted.clone(),
        ),
        (
            "a grant of another label",
            session_holding(
                leak(new_id()),
                project,
                vec![labelled(
                    UserPermission::allow("StatusPageMember"),
                    &seeded.other_label,
                    Some(PermissionScope::Labels),
                )],
            ),
            not_permitted.clone(),
        ),
        (
            "an owned-scope grant of someone who does not own the page",
            session_holding(
                leak(new_id()),
                project,
                vec![scoped("StatusPageMember", PermissionScope::Owned)],
            ),
            not_permitted.clone(),
        ),
        (
            "an API key of the project",
            api_key_headers(project),
            refused(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT),
        ),
        (
            "someone of another project",
            outsider_headers(leak(new_id()), project),
            refused(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT),
        ),
    ];
    for (who, headers, expected) in cases {
        let sent = send_json(&router, Method::POST, ROUTE, &headers, &body).await?;
        assert_eq!(answer(&sent)?, expected, "{who}");
    }
    assert!(
        mail_after(&mailbox, Duration::from_secs(2))
            .await
            .is_empty(),
        "no refused caller sends anything"
    );

    let permitted: Vec<(&str, Headers)> = vec![
        (
            "a grant of the page's label",
            session_holding(
                leak(new_id()),
                project,
                vec![labelled(
                    UserPermission::allow("StatusPageMember"),
                    &seeded.page_label,
                    Some(PermissionScope::Labels),
                )],
            ),
        ),
        (
            "an owned-scope grant of the page's owner",
            session_holding(
                owner,
                project,
                vec![scoped("StatusPageMember", PermissionScope::Owned)],
            ),
        ),
    ];
    for (who, headers) in permitted {
        let sent = send_json(&router, Method::POST, ROUTE, &headers, &body).await?;
        assert_eq!(answer(&sent)?, (StatusCode::OK, json!({})), "{who}");
        let mail = mail_after(&mailbox, Duration::from_secs(20)).await;
        assert_eq!(
            mail.iter().map(|m| m.to.as_str()).collect::<Vec<_>>(),
            vec![TARGET_EMAIL],
            "{who}"
        );
    }

    // A page of another project, and one that is not there, are answered alike.
    let other_project = leak(new_id());
    let foreign = seed(&store, other_project).await?;
    let editor = session_holding(
        leak(new_id()),
        project,
        vec![UserPermission::allow("StatusPageAdmin")],
    );
    for page in [foreign.page.clone(), new_id()] {
        let sent = send_json(&router, Method::POST, ROUTE, &editor, &body_for(&page)).await?;
        assert_eq!(
            answer(&sent)?,
            refused(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT)
        );
    }
    assert!(mail_after(&mailbox, Duration::from_secs(2))
        .await
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn a_request_node_refuses_is_refused_in_its_words() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let (router, store) = platform_over(&pool, &mailbox).await?;
    let project = leak(new_id());
    let seeded = seed(&store, project).await?;
    let editor = session_holding(
        leak(new_id()),
        project,
        vec![UserPermission::allow("StatusPageAdmin")],
    );

    // Signed in first, before the body is read.
    let sent = send_json(
        &router,
        Method::POST,
        ROUTE,
        &[("tenantid", project)],
        &json!({}),
    )
    .await?;
    assert_eq!(
        answer(&sent)?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED })
        )
    );

    let bad_data = |message: &str| (StatusCode::BAD_REQUEST, json!({ "error": message }));
    for (body, expected) in [
        (json!({}), bad_data(STATUS_PAGE_ID_MESSAGE)),
        (
            json!({ "statusPageId": "nope", "email": TARGET_EMAIL }),
            bad_data(STATUS_PAGE_ID_MESSAGE),
        ),
        (
            json!({ "statusPageId": seeded.page }),
            bad_data("Email undefined is not in valid format."),
        ),
        (
            json!({ "statusPageId": seeded.page, "email": "Not An Address" }),
            bad_data("Email not an address is not in valid format."),
        ),
    ] {
        let sent = send_json(&router, Method::POST, ROUTE, &editor, &body).await?;
        assert_eq!(answer(&sent)?, expected, "{body}");
    }
    // The body is read before the caller: someone of another project is told what was wrong
    // with it too.
    let sent = send_json(
        &router,
        Method::POST,
        ROUTE,
        &outsider_headers(leak(new_id()), project),
        &json!({}),
    )
    .await?;
    assert_eq!(answer(&sent)?, bad_data(STATUS_PAGE_ID_MESSAGE));

    let sent = send(
        &router,
        Method::POST,
        ROUTE,
        &editor,
        Some(b"{not json".to_vec()),
    )
    .await?;
    assert_eq!(answer(&sent)?.0, StatusCode::BAD_REQUEST);

    // One project, never across them.
    let mut across = editor.clone();
    across.push(("is-multi-tenant-query", "true"));
    let sent = send_json(
        &router,
        Method::POST,
        ROUTE,
        &across,
        &body_for(&seeded.page),
    )
    .await?;
    assert_eq!(sent.status, StatusCode::BAD_REQUEST);

    // A page that sends nothing at all is refused, saying why.
    sqlx::query(r#"UPDATE "StatusPage" SET "isArchived" = TRUE WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&seeded.page)?)
        .execute(&pool)
        .await?;
    let sent = send_json(
        &router,
        Method::POST,
        ROUTE,
        &editor,
        &body_for(&seeded.page),
    )
    .await?;
    assert_eq!(
        answer(&sent)?,
        bad_data(STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE)
    );
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(project)?)
        .execute(&pool)
        .await?;
    let sent = send_json(
        &router,
        Method::POST,
        ROUTE,
        &editor,
        &body_for(&seeded.page),
    )
    .await?;
    assert_eq!(
        answer(&sent)?,
        bad_data(STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE)
    );
    assert!(mail_after(&mailbox, Duration::from_secs(2))
        .await
        .is_empty());
    Ok(())
}
