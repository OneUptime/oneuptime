//! Who signs in, and how each session ended, is handed to the audit log recorder wherever the
//! session is written (Node's `UserSessionService` and `StatusPagePrivateUserSessionService`,
//! issues #6762 and #6790): by the identity store as it signs people in and out, and by the
//! model hooks for a session revoked through the API, a hook or a job. So is each team somebody
//! joins by signing in through single sign-on (issue #6285).

use chrono::{Duration, Utc};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::request_origin::{
    RequestDeviceInfo, RequestOrigin, SecondFactor, SessionSignIn, SignInMethod,
};
use ou_auth::session_audit::register_session_audit_hooks;
use ou_auth::store::{
    CreatePrivateSessionInput, CreateSessionInput, IdentityStore, PrivateResourceKind,
    PrivateSessionClient, PrivateSsoBinding, PrivateSsoMethod, PrivateUserLink,
};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_db_pg::session_audit::{SessionAuditAction, SessionAuditEvent, SessionOwner};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    RecordingAuditEmitter, SqlxPgExecutor, UpdateBy,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("session-", "audit-", "secret");
const CHROME_ON_MACOS: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// What each event recorded since `seen` says, the parts a test names: action, reason, address.
fn since(
    recorder: &RecordingAuditEmitter,
    seen: usize,
) -> Vec<(SessionAuditAction, Option<String>, Option<String>)> {
    recorder.session_events()[seen..]
        .iter()
        .map(|event| (event.action, event.reason.clone(), event.ip_address.clone()))
        .collect()
}

struct World {
    // Dropped with the test, and its database with it.
    _database: TestPgDatabase,
    pool: PgPool,
    recorder: Arc<RecordingAuditEmitter>,
    store: PgIdentityStore,
    service: PgService,
    user: Uuid,
}

impl World {
    /// Somebody, and the store and the service that write about them, which hand the audit log
    /// the same recorder: none where the test has no PostgreSQL.
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
               VALUES ($1, 1, 'Someone', $2, $2, false, false)"#,
        )
        .bind(user)
        .bind(format!("{user}@example.com"))
        .execute(&pool)
        .await?;
        let recorder = Arc::new(RecordingAuditEmitter::default());
        let config = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, SECRET);
        let mut hooks = PgHookRegistry::new();
        register_session_audit_hooks(&mut hooks)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                hooks,
                audit_emitter: Some(recorder.clone()),
                ..PgServiceConfig::default()
            },
        );
        Ok(Some(Self {
            _database: database,
            store: PgIdentityStore::new(pool.clone(), &config).with_audit_log(recorder.clone()),
            service,
            pool,
            recorder,
            user,
        }))
    }

    async fn sign_in(&self) -> TestResult<String> {
        let session = self
            .store
            .create_session_with_options(CreateSessionInput {
                user_id: self.user.to_string(),
                is_global_login: true,
                user_agent: Some(CHROME_ON_MACOS.to_string()),
                ip_address: Some("203.0.113.7".to_string()),
                device: RequestDeviceInfo::default(),
                sign_in: Some(SessionSignIn::with_second_factor(
                    SignInMethod::Password,
                    SecondFactor::AuthenticatorApp,
                )),
                origin: Some(RequestOrigin {
                    ip_address: Some("203.0.113.7".to_string()),
                    location: Some("Lisbon, Portugal".to_string()),
                    device: Some("Chrome 130 on macOS".to_string()),
                }),
                password_read: None,
            })
            .await?;
        Ok(session.id)
    }

    fn last(&self) -> TestResult<SessionAuditEvent> {
        Ok(self
            .recorder
            .session_events()
            .pop()
            .ok_or("nothing was recorded")?)
    }
}

async fn a_persons_sessions_are_recorded_from_sign_in_to_end(world: &World) -> TestResult {
    let session = world.sign_in().await?;
    let signed_in = world.last()?;
    assert_eq!(signed_in.action, SessionAuditAction::SignIn);
    assert_eq!(signed_in.session_id.to_string(), session);
    assert_eq!(
        signed_in.owner,
        SessionOwner::User {
            user_id: world.user
        }
    );
    assert_eq!(signed_in.reason, None);
    assert_eq!(signed_in.sign_in_method.as_deref(), Some("Password"));
    assert_eq!(
        signed_in.second_factor.as_deref(),
        Some("Authenticator app")
    );
    assert_eq!(signed_in.device.as_deref(), Some("Chrome 130 on macOS"));
    assert_eq!(signed_in.location.as_deref(), Some("Lisbon, Portugal"));
    assert_eq!(signed_in.ip_address.as_deref(), Some("203.0.113.7"));
    assert_eq!(signed_in.signed_in_at, None);

    let (user, elsewhere) = (world.user.to_string(), Some("198.51.100.9"));
    assert!(
        world
            .store
            .revoke_session(&session, Some(&user), elsewhere)
            .await?
    );
    let signed_out = world.last()?;
    assert_eq!(
        (signed_out.action, signed_out.reason.as_deref()),
        (SessionAuditAction::SignOut, Some("Signed out"))
    );
    // They signed out from there, wherever the session was used last.
    assert_eq!(signed_out.ip_address.as_deref(), elsewhere);
    // Its end says the same of its sign-in, and when that was.
    assert_eq!(signed_out.sign_in_method, signed_in.sign_in_method);
    assert_eq!(signed_out.device, signed_in.device);
    assert!(signed_out.signed_in_at.is_some() && signed_out.last_active_at.is_some());
    assert_eq!(signed_out.ended_at, None);

    // One that ended already ends no second time.
    let seen = world.recorder.session_events().len();
    world
        .store
        .revoke_session(&session, Some(&user), elsewhere)
        .await?;
    world
        .store
        .end_session(&session, "Refresh token expired", None)
        .await?;
    assert!(since(&world.recorder, seen).is_empty());

    // A password reset ends every session; a refresh token that ran out did when it expired.
    let (first, second) = (world.sign_in().await?, world.sign_in().await?);
    let seen = world.recorder.session_events().len();
    let expired_at = Utc::now() - chrono::Duration::hours(2);
    sqlx::query(r#"UPDATE "UserSession" SET "refreshTokenExpiresAt" = $2 WHERE "_id" = $1::uuid"#)
        .bind(&first)
        .bind(expired_at)
        .execute(&world.pool)
        .await?;
    world
        .store
        .end_session(&first, "Refresh token expired", None)
        .await?;
    let ran_out = world.last()?;
    assert_eq!(ran_out.action, SessionAuditAction::SessionTimeout);
    assert_eq!(
        ran_out.ended_at.map(|at| at.timestamp()),
        Some(expired_at.timestamp())
    );
    let person = world.store.find_user_by_id(&world.user.to_string()).await?;
    let person = person.ok_or("no account")?;
    world
        .store
        .set_password_and_end_sessions(&person, &person, None)
        .await?;
    let from = || Some("203.0.113.7".to_string());
    assert_eq!(
        since(&world.recorder, seen),
        [
            (
                SessionAuditAction::SessionTimeout,
                Some("Not used for 30 days".to_string()),
                from()
            ),
            (
                SessionAuditAction::SessionRevoked,
                Some("Password reset".to_string()),
                from()
            ),
        ]
    );
    assert_eq!(world.last()?.session_id.to_string(), second);

    // The first proof of the address ends every session too, and says that it was that.
    let third = world.sign_in().await?;
    world.store.update_unproved_user(&person, &person).await?;
    let given = world.store.give_to_owner_of_address(&person, &person, None);
    assert!(given.await?);
    let proved = world.last()?;
    assert_eq!(proved.session_id.to_string(), third);
    assert_eq!(
        (proved.action, proved.reason.as_deref()),
        (
            SessionAuditAction::SessionRevoked,
            Some("Signed out when the owner of the email address first confirmed it")
        )
    );
    Ok(())
}

/// A session revoked by a write of its table - through the API, by a model hook, by a job - is
/// recorded by the table's hooks.
async fn a_session_revoked_by_a_write_is_recorded_once(world: &World) -> TestResult {
    let (ended, live) = (world.sign_in().await?, world.sign_in().await?);
    world.store.revoke_session(&ended, None, None).await?;
    let seen = world.recorder.session_events().len();
    let sessions = find_table("UserSession").ok_or("no UserSession table")?;
    let revoke_every_session = || {
        UpdateBy::new(
            object(json!({ "userId": world.user.to_string() })),
            object(json!({ "isRevoked": true, "revokedReason": "User blocked" })),
            InteractionProps::root(),
        )
    };
    world
        .service
        .update_by(sessions, revoke_every_session())
        .await?;
    // The one signed out already ended then.
    assert_eq!(
        since(&world.recorder, seen),
        [(
            SessionAuditAction::SessionRevoked,
            Some("Account blocked by a server admin".to_string()),
            Some("203.0.113.7".to_string())
        )]
    );
    assert_eq!(world.last()?.session_id.to_string(), live);
    // A write that revokes nothing records nothing.
    world
        .service
        .update_by(
            sessions,
            UpdateBy::new(
                object(json!({ "userId": world.user.to_string() })),
                object(json!({ "deviceName": "Laptop" })),
                InteractionProps::root(),
            ),
        )
        .await?;
    world
        .service
        .update_by(sessions, revoke_every_session())
        .await?;
    assert_eq!(world.recorder.session_events().len(), seen + 1);
    Ok(())
}

async fn a_status_page_readers_sessions_are_recorded_in_its_project(world: &World) -> TestResult {
    let (project, page, reader, provider) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Readers', $2)"#,
    )
    .bind(project)
    .bind(project.to_string())
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Status', $3)"#,
    )
    .bind(page)
    .bind(project)
    .bind(page.to_string())
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPagePrivateUser" ("_id", "version", "projectId", "statusPageId", "email")
           VALUES ($1, 1, $2, $3, 'reader@example.com')"#,
    )
    .bind(reader)
    .bind(project)
    .bind(page)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSSO" ("_id", "version", "projectId", "statusPageId", "name",
             "description", "signatureMethod", "digestMethod", "signOnURL", "issuerURL",
             "publicCertificate", "isEnabled")
           VALUES ($1, 1, $2, $3, 'Okta', 'SAML', 'RSA-SHA256', 'SHA256',
             'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true)"#,
    )
    .bind(provider)
    .bind(project)
    .bind(page)
    .execute(&world.pool)
    .await?;
    let kind = PrivateResourceKind::StatusPage;
    let (page_id, reader_id) = (page.to_string(), reader.to_string());
    let through_okta = PrivateSsoBinding {
        method: PrivateSsoMethod::Saml,
        provider_id: provider.to_string(),
    };
    let session = world
        .store
        .create_private_session_with_sso(kind, &page_id, &reader_id, Some(through_okta.clone()))
        .await?;
    let signed_in = world.last()?;
    assert_eq!(signed_in.action, SessionAuditAction::SignIn);
    assert_eq!(
        signed_in.owner,
        SessionOwner::StatusPageReader {
            project_id: project,
            status_page_id: page,
            email: Some("reader@example.com".to_string()),
        }
    );
    assert_eq!(
        signed_in.sign_in_method.as_deref(),
        Some("SAML single sign-on")
    );
    assert_eq!(signed_in.sso_provider.as_deref(), Some("Okta"));

    let from = Some("198.51.100.9");
    assert!(
        world
            .store
            .revoke_private_session(&session.id, from)
            .await?
    );
    let signed_out = world.last()?;
    assert_eq!(
        (signed_out.action, signed_out.reason.as_deref()),
        (SessionAuditAction::SignOut, Some("Signed out"))
    );
    assert_eq!(signed_out.ip_address.as_deref(), from);

    // One that keeps how its reader signed in, and not the provider's name, still names it.
    world
        .store
        .create_private_session_with_options(CreatePrivateSessionInput {
            kind,
            resource_id: page_id.clone(),
            user_id: reader_id.clone(),
            sso_binding: Some(through_okta),
            sign_in: Some(SessionSignIn::simple(SignInMethod::Saml)),
            origin: None,
            client: PrivateSessionClient {
                ip_address: from.map(str::to_string),
                user_agent: Some(CHROME_ON_MACOS.to_string()),
                device: RequestDeviceInfo::default(),
            },
            password_read: None,
        })
        .await?;
    let signed_in = world.last()?;
    assert_eq!(
        signed_in.sign_in_method.as_deref(),
        Some("SAML single sign-on")
    );
    assert_eq!(signed_in.sso_provider.as_deref(), Some("Okta"));
    assert_eq!(signed_in.device.as_deref(), Some("Chrome 130 on macOS"));
    assert_eq!(signed_in.ip_address.as_deref(), from);
    world
        .store
        .create_private_session(kind, &page_id, &reader_id)
        .await?;
    let (link, in_a_day) = (
        PrivateUserLink::ResetPassword,
        Utc::now() + Duration::days(1),
    );
    let read = world
        .store
        .keep_private_user_link(kind, &reader_id, link, "the-link", in_a_day)
        .await?
        .ok_or("nobody to send the link to")?;
    let reset = world
        .store
        .reset_private_user_password(&read, "the-password", "the-salt")
        .await?;
    assert!(reset.is_some());
    let revoked = world.last()?;
    assert_eq!(
        (revoked.action, revoked.reason.as_deref()),
        (SessionAuditAction::SessionRevoked, Some("Password changed"))
    );
    Ok(())
}

#[tokio::test]
async fn sign_ins_and_session_ends_are_handed_to_the_audit_log() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    a_persons_sessions_are_recorded_from_sign_in_to_end(&world).await?;
    a_session_revoked_by_a_write_is_recorded_once(&world).await?;
    a_status_page_readers_sessions_are_recorded_in_its_project(&world).await
}

/// Whoever signs in to a project through its single sign-on for the first time joins the teams of
/// it: each is in the project's audit log as their own doing, once, however often they sign in.
#[tokio::test]
async fn each_team_somebody_joins_by_signing_in_is_recorded_as_their_doing() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let [project, on_call, support, billing] = [(); 4].map(|()| Uuid::new_v4());
    // Somebody put them in the billing team before.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Acme', 'acme');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{on_call}', 1, '{project}', 'On call', 'on-call'),
                  ('{support}', 1, '{project}', 'Support', 'support'),
                  ('{billing}', 1, '{project}', 'Billing', 'billing');
           INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation")
           VALUES (1, '{project}', '{billing}', '{user}', TRUE)"#,
        user = world.user
    )))
    .execute(&world.pool)
    .await?;

    let teams = [on_call, support, billing].map(|team| team.to_string());
    let (project, user) = (project.to_string(), world.user.to_string());
    for _ in 0..2 {
        world
            .store
            .add_user_to_project_teams(&project, &user, &teams)
            .await?;
    }

    let mut recorded: Vec<String> = Vec::new();
    for entry in world.recorder.events() {
        assert_eq!(
            (entry.table_name.as_str(), entry.operation.as_str()),
            ("TeamMember", "create")
        );
        assert_eq!(entry.tenant_id.as_ref(), Some(&project));
        assert_eq!(
            (entry.actor_type.as_str(), entry.user_id.as_ref()),
            ("User", Some(&user))
        );
        recorded.push(entry.record_id);
    }
    recorded.sort();
    let joined: Vec<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "TeamMember" WHERE "teamId" = ANY($1) ORDER BY 1"#,
    )
    .bind([on_call, support])
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(joined.len(), 2);
    assert_eq!(recorded, joined);
    Ok(())
}
