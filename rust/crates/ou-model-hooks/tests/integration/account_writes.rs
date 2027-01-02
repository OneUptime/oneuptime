//! What a write to an account, or to the server's own sign-in settings, is held to and what it
//! ends, asked as the dashboards ask it - `PUT` and `DELETE /api/user/:id`, `PUT
//! /api/global-config/:id`, `POST /api/global-sso` - of the CRUD routes over this crate's hooks,
//! with who is who read by `PgAuthResolver` from rows written as Node writes them (Node's
//! `UserService`, `GlobalConfigService` and `GlobalSsoService`): a change to how someone signs
//! in waits until the session that asks has confirmed it's its person's, and goes through once
//! it has; a new password, a block and the server's two-factor requirement end the sessions
//! they end, on every server.

use async_trait::async_trait;
use axum::body::Body;
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    find_table, AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CreateBy, DbError,
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_model_hooks::{
    register_model_hooks, HookCache, ModelHookDeps, ServerEmailStatus, UserSeatLimitChecker,
};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("account-", "writes-", "secret");
const GLOBAL_CONFIG_ID: &str = "00000000-0000-0000-0000-000000000000";
const NEW_PASSWORD: &str = "a quiet harbour at dusk";

/// Every change the hooks announce.
#[derive(Default)]
struct Heard(Mutex<Vec<AccessChange>>);

#[async_trait]
impl AccessChangeAnnouncer for Heard {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

impl Heard {
    fn heard_account_changed(&self, user: &str) -> bool {
        self.0.lock().iter().any(|change| {
            matches!(change, AccessChange::AccountChanged { user_id } if user_id.eq_ignore_ascii_case(user))
        })
    }
}

/// Whether the server can send email, as a test says.
#[derive(Debug)]
struct CanSendEmail(AtomicBool);

#[async_trait]
impl ServerEmailStatus for CanSendEmail {
    async fn can_send_email(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The API over one database, as several signed-in people use it.
struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    /// What OneUptime itself writes with: the same hooks as the routes'.
    service: PgService,
    cache: Arc<LocalCacheBackend>,
    heard: Arc<Heard>,
    can_send_email: Arc<CanSendEmail>,
}

/// Someone signed in: their account and the session they ask with.
struct Person {
    id: String,
    session: String,
    token: String,
}

/// An answer: its status and its body.
#[derive(Debug)]
struct Answer {
    status: StatusCode,
    body: Value,
}

impl Answer {
    fn message(&self) -> &str {
        self.body["error"]
            .as_str()
            .or_else(|| self.body["message"].as_str())
            .unwrap_or_default()
    }

    /// Whether the dashboards are asked to have the person confirm it's them, for `purpose`.
    fn asks_to_confirm(&self, purpose: &str) -> bool {
        self.status == StatusCode::BAD_REQUEST
            && self.body["refusalCode"] == json!("reauthentication_required")
            && self.body["reauthenticationPurpose"] == json!(purpose)
    }
}

async fn world() -> TestResult<Option<World>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let hook_cache: Arc<dyn HookCache> = cache.clone();
    let heard = Arc::new(Heard::default());
    let relay = AccessChangeRelay::new();
    relay.relay_to(heard.clone());
    let can_send_email = Arc::new(CanSendEmail(AtomicBool::new(true)));
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(hook_cache)
            .with_access_changes(relay)
            .with_server_email(can_send_email.clone()),
    )?;
    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        SECRET.to_string(),
    );
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service_config = PgServiceConfig {
        encryption_secret: SECRET.to_string(),
        hooks,
        ..PgServiceConfig::default()
    };
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: executor.clone(),
        auth_resolver: Arc::new(resolver),
        service_config: service_config.clone(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1::uuid, 1) ON CONFLICT DO NOTHING"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;
    Ok(Some(World {
        _db: db,
        pool,
        app,
        service: PgService::new(executor, service_config),
        cache,
        heard,
        can_send_email,
    }))
}

impl World {
    /// A new account with a password and links it was sent, signed in.
    async fn person(&self, is_master_admin: bool) -> TestResult<Person> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password",
                 "isMasterAdmin", "isBlocked", "resetPasswordToken", "resetPasswordExpires",
                 "magicLinkToken", "magicLinkExpires")
               VALUES ($1::uuid, 1, 'Someone', $1 || '@example.com', $1, 'stored', $2, false,
                 'reset-' || $1, now() + interval '1 day', 'magic-' || $1, now() + interval '1 day')"#,
        )
        .bind(&id)
        .bind(is_master_admin)
        .execute(&self.pool)
        .await?;
        let (session, token) = self.session_of(&id, is_master_admin).await?;
        Ok(Person { id, session, token })
    }

    async fn session_of(&self, user: &str, is_master_admin: bool) -> TestResult<(String, String)> {
        let session = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
            VALUES ($1::uuid, 1, $2::uuid, $1, now() + interval '1 day', false)"#,
        )
        .bind(&session)
        .bind(user)
        .execute(&self.pool)
        .await?;
        let token = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: user.to_string(),
                email: format!("{user}@example.com"),
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id: session.clone(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            chrono::Utc::now().timestamp() - 1,
            900,
        );
        Ok((session, token))
    }

    /// The person confirms it's them in their session, as `POST /user/reauthentication` keeps it.
    async fn confirms(&self, person: &Person) -> TestResult {
        let kept = json!({
            "userId": person.id, "confirmedAt": chrono::Utc::now().timestamp_millis(),
        });
        self.cache
            .set(
                &format!("reauthentication:confirmed:{}", person.session),
                kept.to_string(),
                Duration::from_secs(600),
            )
            .await?;
        Ok(())
    }

    async fn ask(
        &self,
        person: &Person,
        method: Method,
        path: &str,
        body: Value,
    ) -> TestResult<Answer> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/{path}"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", person.token))
            .body(Body::from(serde_json::to_vec(&body)?))?;
        self.answer(request).await
    }

    /// The same, asked with an API key in place of a session.
    async fn ask_with_key(
        &self,
        key: &str,
        method: Method,
        path: &str,
        body: Value,
    ) -> TestResult<Answer> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/{path}"))
            .header("content-type", "application/json")
            .header("apikey", key)
            .body(Body::from(serde_json::to_vec(&body)?))?;
        self.answer(request).await
    }

    async fn answer(&self, request: Request<Body>) -> TestResult<Answer> {
        let response =
            tokio::time::timeout(Duration::from_secs(60), self.app.clone().oneshot(request))
                .await??;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(Answer { status, body })
    }

    async fn change(&self, by: &Person, whose: &str, data: Value) -> TestResult<Answer> {
        self.ask(
            by,
            Method::PUT,
            &format!("user/{whose}"),
            json!({ "data": data }),
        )
        .await
    }

    /// Whether the account's password is still the one it was made with, and how many of its
    /// links work.
    async fn password_and_links(&self, user: &str) -> TestResult<(bool, i64)> {
        Ok(sqlx::query_as(
            r#"SELECT "password" = 'stored',
                 (("resetPasswordToken" IS NOT NULL)::int + ("magicLinkToken" IS NOT NULL)::int)::bigint
               FROM "User" WHERE "_id" = $1::uuid"#,
        )
        .bind(user)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Someone's address, the one that waits for its link, and when that link stops working.
    async fn addresses(
        &self,
        user: &str,
    ) -> TestResult<(String, Option<String>, Option<DateTime<Utc>>)> {
        let addresses = sqlx::query_as(
            r#"SELECT "email", "newUnverifiedTemporaryEmail", "newUnverifiedTemporaryEmailExpires"
               FROM "User" WHERE "_id" = $1::uuid"#,
        );
        Ok(addresses.bind(user).fetch_one(&self.pool).await?)
    }

    /// Why each session of `user` ended, the live ones as none.
    async fn ends(&self, user: &str) -> TestResult<Vec<Option<String>>> {
        Ok(sqlx::query_scalar(
            r#"SELECT CASE WHEN "isRevoked" THEN COALESCE("revokedReason", '') END
               FROM "UserSession" WHERE "userId" = $1::uuid ORDER BY 1 NULLS LAST"#,
        )
        .bind(user)
        .fetch_all(&self.pool)
        .await?)
    }
}

async fn a_password_waits_for_a_confirmation_and_ends_what_was_given_under_the_old_one(
    world: &World,
) -> TestResult {
    let person = world.person(false).await?;
    world.session_of(&person.id, false).await?;
    let new_password = json!({ "password": NEW_PASSWORD });
    let asked = world
        .change(&person, &person.id, new_password.clone())
        .await?;
    assert!(asked.asks_to_confirm("OwnSignIn"), "{asked:?}");
    // A Sign In Again does not stand for the password of an account that has one: it may have come
    // through the own provider of a project, which vouches for anybody.
    sqlx::query(
        r#"UPDATE "UserSession" SET "additionalInfo" = jsonb_build_object(
             'signInMethod', 'SAML single sign-on', 'projectId', gen_random_uuid(),
             'signInAgain', jsonb_build_object('reauthenticatedAt', $2::text))
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&person.session)
    .bind(Utc::now().to_rfc3339())
    .execute(&world.pool)
    .await?;
    let asked = world
        .change(&person, &person.id, new_password.clone())
        .await?;
    assert!(asked.asks_to_confirm("OwnSignIn"), "{asked:?}");
    assert_eq!(world.password_and_links(&person.id).await?, (true, 2));
    assert_eq!(world.ends(&person.id).await?, [None, None]);

    world.confirms(&person).await?;
    // The rule for a new password holds however it comes.
    let weak = world
        .change(&person, &person.id, json!({ "password": "password123" }))
        .await?;
    assert_eq!(weak.status, StatusCode::BAD_REQUEST, "{weak:?}");
    assert_eq!(world.password_and_links(&person.id).await?, (true, 2));
    let wrong_codes = format!(
        "identity:two-factor-wrong-codes:{{{}}}:authenticator-code",
        person.id
    );
    world
        .cache
        .set(&wrong_codes, "7".to_string(), Duration::from_secs(600))
        .await?;

    let changed = world.change(&person, &person.id, new_password).await?;
    assert_eq!(changed.status, StatusCode::OK, "{changed:?}");
    assert_eq!(world.password_and_links(&person.id).await?, (false, 0));
    let ended = Some("Password changed".to_string());
    assert_eq!(world.ends(&person.id).await?, [ended.clone(), ended]);
    assert_eq!(world.cache.get(&wrong_codes).await?, None);
    Ok(())
}

async fn a_new_address_waits_for_a_confirmation_but_a_saved_profile_does_not(
    world: &World,
) -> TestResult {
    let person = world.person(false).await?;
    // Every save of the profile's form sends the address the account has.
    let saved = world
        .change(
            &person,
            &person.id,
            json!({ "name": "Someone Else", "email": format!("{}@example.com", person.id) }),
        )
        .await?;
    assert_eq!(saved.status, StatusCode::OK, "{saved:?}");
    let new_address = json!({ "email": format!("new-{}@example.com", person.id) });
    let asked = world
        .change(&person, &person.id, new_address.clone())
        .await?;
    assert!(asked.asks_to_confirm("OwnSignIn"), "{asked:?}");
    world.confirms(&person).await?;
    let changed = world.change(&person, &person.id, new_address).await?;
    assert_eq!(changed.status, StatusCode::OK, "{changed:?}");
    // It waits for its link, and the account keeps its address until then. The account says when
    // the link stops working, a day from now.
    let address = format!("{}@example.com", person.id);
    let (email, waiting, expires) = world.addresses(&person.id).await?;
    assert_eq!(email, address);
    assert_eq!(waiting, Some(format!("new-{}@example.com", person.id)));
    let link_expires: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "expires" FROM "EmailVerificationToken" WHERE "userId" = $1::uuid"#,
    )
    .bind(&person.id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(expires, Some(link_expires));
    let lasts = link_expires - Utc::now();
    assert!(
        lasts <= TimeDelta::hours(24) && lasts > TimeDelta::minutes(23 * 60 + 50),
        "{lasts}"
    );

    // Another account's address waits as a free one does: nothing tells the two apart.
    let holder = world.person(false).await?;
    let taken = format!("{}@example.com", holder.id);
    let asked = world.change(&person, &person.id, json!({ "email": taken }));
    let asked = asked.await?;
    assert_eq!(asked.status, StatusCode::OK, "{asked:?}");
    let (email, waiting, expires) = world.addresses(&person.id).await?;
    assert_eq!((email, waiting), (address.clone(), Some(taken)));
    assert!(expires.is_some_and(|expires| expires >= link_expires));

    // Cancel Change.
    let cancelled = world.change(
        &person,
        &person.id,
        json!({ "newUnverifiedTemporaryEmail": null }),
    );
    let cancelled = cancelled.await?;
    assert_eq!(cancelled.status, StatusCode::OK, "{cancelled:?}");
    let nothing_waits = world.addresses(&person.id).await?;
    assert_eq!(nothing_waits, (address, None, None));
    Ok(())
}

/// A change of address that waits for its link ends with a new password, whoever writes it, and
/// with the address a master admin gives the account.
async fn what_moves_or_locks_an_account_ends_a_change_of_address_that_waits(
    world: &World,
) -> TestResult {
    let admin = world.person(true).await?;
    world.confirms(&admin).await?;
    let new_password = json!({ "password": NEW_PASSWORD });
    let new_address = json!({ "email": format!("moved-{}@example.com", Uuid::new_v4()) });
    for (by_admin, change) in [
        (false, new_password.clone()),
        (true, new_password),
        (true, new_address),
    ] {
        let person = world.person(false).await?;
        world.confirms(&person).await?;
        let wanted = format!("wanted-{}@example.com", person.id);
        let asked = world.change(&person, &person.id, json!({ "email": wanted }));
        let asked = asked.await?;
        assert_eq!(asked.status, StatusCode::OK, "{asked:?}");
        assert_eq!(world.addresses(&person.id).await?.1, Some(wanted));

        let by = if by_admin { &admin } else { &person };
        let changed = world.change(by, &person.id, change.clone()).await?;
        assert_eq!(changed.status, StatusCode::OK, "{change} {changed:?}");
        let (_, waiting, expires) = world.addresses(&person.id).await?;
        assert_eq!((waiting, expires), (None, None), "{change}");
    }

    // One asked for in the same write waits as any other does.
    let person = world.person(false).await?;
    world.confirms(&person).await?;
    let wanted = format!("wanted-{}@example.com", person.id);
    let both = json!({ "email": wanted, "password": NEW_PASSWORD });
    let changed = world.change(&person, &person.id, both).await?;
    assert_eq!(changed.status, StatusCode::OK, "{changed:?}");
    assert_eq!(world.password_and_links(&person.id).await?, (false, 0));
    let (_, waiting, expires) = world.addresses(&person.id).await?;
    assert_eq!(waiting, Some(wanted));
    assert!(expires.is_some_and(|expires| expires > Utc::now()));
    Ok(())
}

/// Whether an answer refuses one more change of an email address this hour.
fn asked_too_often(answer: &Answer) -> bool {
    answer.status == StatusCode::TOO_MANY_REQUESTS
        && answer.message()
            == "You have asked to change your email address too many times in the last hour. Please try again later."
}

/// Each new address is emailed, so an account asks for five an hour, and an address is asked for
/// five times an hour.
async fn a_new_address_is_asked_for_five_times_an_hour(world: &World) -> TestResult {
    let person = world.person(false).await?;
    world.confirms(&person).await?;
    for nth in 1..=5 {
        let new_address = json!({ "email": format!("{nth}-{}@example.com", person.id) });
        let asked = world.change(&person, &person.id, new_address).await?;
        assert_eq!(asked.status, StatusCode::OK, "{nth} {asked:?}");
    }
    let wanted = format!("wanted-{}@example.com", person.id);
    let sixth = json!({ "name": "Someone Else", "email": wanted });
    let refused = world.change(&person, &person.id, sixth).await?;
    assert!(asked_too_often(&refused), "{refused:?}");
    // Nothing of it is saved, and there is no link to email.
    let (name, waiting, links): (String, Option<String>, i64) = sqlx::query_as(
        r#"SELECT "name", "newUnverifiedTemporaryEmail",
             (SELECT count(*) FROM "EmailVerificationToken" WHERE "userId" = "User"."_id")
           FROM "User" WHERE "_id" = $1::uuid"#,
    )
    .bind(&person.id)
    .fetch_one(&world.pool)
    .await?;
    let fifth = format!("5-{}@example.com", person.id);
    assert_eq!((name.as_str(), waiting, links), ("Someone", Some(fifth), 5));

    // It used up nothing of the address's hour: five others ask for the address, in whichever
    // letters they write it, and the sixth is refused.
    for nth in 1..=6 {
        let other = world.person(false).await?;
        world.confirms(&other).await?;
        let written = if nth % 2 == 0 {
            wanted.to_uppercase()
        } else {
            wanted.clone()
        };
        let asked = world
            .change(&other, &other.id, json!({ "email": written }))
            .await?;
        assert_eq!(asked_too_often(&asked), nth == 6, "{nth} {asked:?}");
        assert_eq!(asked.status == StatusCode::OK, nth < 6, "{nth} {asked:?}");
    }
    Ok(())
}

/// What a master admin writes, of their own account or of somebody else's, and what OneUptime
/// writes itself, as for an identity provider's SCIM, is not asked for but written: it is not
/// counted.
async fn an_address_an_admin_or_an_identity_provider_writes_is_not_counted(
    world: &World,
) -> TestResult {
    let (mut admin, mut person) = (world.person(true).await?, world.person(false).await?);
    let users = find_table("User").ok_or("User table")?;
    for nth in 1..=6 {
        for whose in [person.id.clone(), admin.id.clone()] {
            // A new address ends the sessions of whoever has it, the admin's own too.
            (admin.session, admin.token) = world.session_of(&admin.id, true).await?;
            world.confirms(&admin).await?;
            let new_address = json!({ "email": format!("{nth}-{whose}@example.com") });
            let written = world.change(&admin, &whose, new_address).await?;
            assert_eq!(written.status, StatusCode::OK, "{nth} {written:?}");
        }
        let provisioned = format!("scim-{nth}-{}@example.com", person.id);
        let update = UpdateBy::by_id(
            Uuid::parse_str(&person.id)?,
            Map::from_iter([("email".to_string(), json!(provisioned))]),
            InteractionProps::root(),
        );
        assert_eq!(world.service.update_by(users, update).await?, 1);
        assert_eq!(world.addresses(&person.id).await?.0, provisioned);
    }
    (person.session, person.token) = world.session_of(&person.id, false).await?;
    world.confirms(&person).await?;
    let new_address = json!({ "email": format!("own-{}@example.com", person.id) });
    let asked = world.change(&person, &person.id, new_address).await?;
    assert_eq!(asked.status, StatusCode::OK, "{asked:?}");
    Ok(())
}

/// A server that cannot send email could never confirm a person's new address, so it says so,
/// before it asks them to confirm anything. The rest of their profile is saved, and a master admin
/// changes addresses as before.
async fn a_server_without_email_refuses_a_persons_new_address(world: &World) -> TestResult {
    let (person, admin) = (world.person(false).await?, world.person(true).await?);
    let address = format!("{}@example.com", person.id);
    let new_address = json!({ "email": format!("new-{address}") });
    world.can_send_email.0.store(false, Ordering::SeqCst);
    let refused = world
        .change(&person, &person.id, new_address.clone())
        .await?;
    assert_eq!(
        (refused.status, refused.message()),
        (
            StatusCode::BAD_REQUEST,
            "This server cannot send email yet, so it cannot confirm a new email address. Ask your server's admin to change your email address."
        ),
        "{refused:?}"
    );
    let nothing_waits = (address.clone(), None, None);
    assert_eq!(world.addresses(&person.id).await?, nothing_waits);

    let profile = json!({ "name": "Someone Else", "email": address });
    let saved = world.change(&person, &person.id, profile).await?;
    assert_eq!(saved.status, StatusCode::OK, "{saved:?}");
    world.confirms(&admin).await?;
    let written = world.change(&admin, &person.id, new_address).await?;
    assert_eq!(written.status, StatusCode::OK, "{written:?}");
    world.can_send_email.0.store(true, Ordering::SeqCst);
    Ok(())
}

async fn two_factor_authentication_is_its_owners_to_switch(world: &World) -> TestResult {
    let person = world.person(false).await?;
    let (on, off) = (
        json!({ "enableTwoFactorAuth": true }),
        json!({ "enableTwoFactorAuth": false }),
    );
    let nothing_set_up = world.change(&person, &person.id, on.clone()).await?;
    assert_eq!(
        (nothing_set_up.status, nothing_set_up.message()),
        (
            StatusCode::BAD_REQUEST,
            "Set up an authenticator app, a security key or a passkey first, then turn on two factor authentication."
        ),
        "{nothing_set_up:?}"
    );
    sqlx::query(
        r#"INSERT INTO "UserTotpAuth" ("_id", "version", "userId", "name", "twoFactorSecret", "twoFactorOtpUrl", "isVerified")
        VALUES (gen_random_uuid(), 1, $1::uuid, 'Phone', 'secret', 'otpauth://totp/x', true)"#,
    )
    .bind(&person.id)
    .execute(&world.pool)
    .await?;
    // They and somebody else let a project's single sign-on sign them in, without a second step,
    // and were emailed a link that asks for another of its providers: a deleted row.
    let another = world.person(false).await?;
    let people = [&person.id, &another.id];
    sqlx::query(
        r#"WITH p AS (INSERT INTO "Project" ("_id", "version", "name", "slug")
                      VALUES (gen_random_uuid(), 1, 'Acme', $1[1]) RETURNING "_id")
           INSERT INTO "UserProjectSsoConsent" ("_id", "version", "projectId", "userId", "deletedAt")
           SELECT gen_random_uuid(), 1, p."_id", who::uuid, asked
           FROM p, unnest($1::text[]) AS who, unnest(ARRAY[NULL, now()]) AS asked"#,
    )
    .bind(people.map(String::as_str))
    .execute(&world.pool)
    .await?;
    let consents = async || {
        sqlx::query_as::<_, (i64, i64)>(
            r#"SELECT COUNT(*) FILTER (WHERE "userId" = $1::uuid),
                 COUNT(*) FILTER (WHERE "userId" = $2::uuid) FROM "UserProjectSsoConsent""#,
        )
        .bind(&person.id)
        .bind(&another.id)
        .fetch_one(&world.pool)
        .await
    };
    assert_eq!(consents().await?, (2, 2));
    let turned_on = world.change(&person, &person.id, on.clone()).await?;
    assert_eq!(turned_on.status, StatusCode::OK, "{turned_on:?}");
    // Each asks their mailbox again, and for the second step.
    assert_eq!(consents().await?, (0, 2));
    let asked = world.change(&person, &person.id, off.clone()).await?;
    assert!(asked.asks_to_confirm("OwnSignIn"), "{asked:?}");

    // Nobody switches someone else's, a master admin included: the routes built for that do.
    let admin = world.person(true).await?;
    world.confirms(&admin).await?;
    for (whose, refusal) in [
        (
            &off,
            "You can only turn off two factor authentication for your own account.",
        ),
        (
            &on,
            "You can only turn on two factor authentication for your own account.",
        ),
    ] {
        let refused = world.change(&admin, &person.id, whose.clone()).await?;
        assert_eq!(
            (refused.status, refused.message()),
            (StatusCode::BAD_REQUEST, refusal),
            "{refused:?}"
        );
    }
    world.confirms(&person).await?;
    let turned_off = world.change(&person, &person.id, off).await?;
    assert_eq!(turned_off.status, StatusCode::OK, "{turned_off:?}");
    Ok(())
}

async fn a_master_admins_changes_to_accounts_wait_for_theirs(world: &World) -> TestResult {
    let admin = world.person(true).await?;
    let person = world.person(false).await?;
    for data in [
        json!({ "isMasterAdmin": true }),
        json!({ "password": NEW_PASSWORD }),
        json!({ "email": format!("moved-{}@example.com", person.id) }),
    ] {
        let asked = world.change(&admin, &person.id, data.clone()).await?;
        assert!(asked.asks_to_confirm("AdminChange"), "{data} {asked:?}");
    }
    // Blocking takes a way in away, and must be possible at once.
    let blocked = world
        .change(&admin, &person.id, json!({ "isBlocked": true }))
        .await?;
    assert_eq!(blocked.status, StatusCode::OK, "{blocked:?}");
    assert_eq!(
        world.ends(&person.id).await?,
        [Some("User blocked".to_string())]
    );
    assert!(world.heard.heard_account_changed(&person.id));

    world.confirms(&admin).await?;
    // A failed email update (duplicate email) must NOT burn active reset or magic links (#16132).
    let duplicate = world
        .change(
            &admin,
            &person.id,
            json!({ "email": format!("{}@example.com", admin.id) }),
        )
        .await?;
    assert_eq!(duplicate.status, StatusCode::BAD_REQUEST, "{duplicate:?}");
    assert_eq!(world.password_and_links(&person.id).await?, (true, 2));

    // Rewriting the same email keeps active links intact too.
    let unchanged = world
        .change(
            &admin,
            &person.id,
            json!({ "email": format!("{}@example.com", person.id) }),
        )
        .await?;
    assert_eq!(unchanged.status, StatusCode::OK, "{unchanged:?}");
    assert_eq!(world.password_and_links(&person.id).await?, (true, 2));

    let moved = world
        .change(
            &admin,
            &person.id,
            json!({ "email": format!("moved-{}@example.com", person.id) }),
        )
        .await?;
    assert_eq!(moved.status, StatusCode::OK, "{moved:?}");
    // The links sent to the old address went with it atomically.
    assert_eq!(world.password_and_links(&person.id).await?, (true, 0));
    let promoted = world
        .change(&admin, &person.id, json!({ "isMasterAdmin": true }))
        .await?;
    assert_eq!(promoted.status, StatusCode::OK, "{promoted:?}");
    Ok(())
}

/// Whoever is made a master admin signs in again as one: the sessions they had were opened under
/// the rules for everybody else, by a project's own provider or with a password alone. It makes
/// no difference that the server asks no second step of its master admins, or that they have
/// one. An account that is a master admin already stays signed in when it is written again.
async fn whoever_is_made_a_master_admin_signs_in_again(world: &World) -> TestResult {
    let admin = world.person(true).await?;
    world.confirms(&admin).await?;
    let signed_in_twice = world.person(false).await?;
    world.session_of(&signed_in_twice.id, false).await?;
    let with_second_step = world.person(false).await?;
    sqlx::query(r#"UPDATE "User" SET "enableTwoFactorAuth" = true WHERE "_id" = $1::uuid"#)
        .bind(&with_second_step.id)
        .execute(&world.pool)
        .await?;
    let from_single_sign_on = world.person(false).await?;
    sqlx::query(r#"UPDATE "User" SET "isPasswordGenerated" = true WHERE "_id" = $1::uuid"#)
        .bind(&from_single_sign_on.id)
        .execute(&world.pool)
        .await?;
    let ended = Some("Made a master admin".to_string());
    let promoted = json!({ "isMasterAdmin": true });
    for (person, sessions) in [
        (&signed_in_twice, 2),
        (&with_second_step, 1),
        (&from_single_sign_on, 1),
    ] {
        let saved = world.change(&admin, &person.id, promoted.clone()).await?;
        assert_eq!(saved.status, StatusCode::OK, "{saved:?}");
        assert_eq!(
            world.ends(&person.id).await?,
            vec![ended.clone(); sessions],
            "{}",
            person.id
        );
    }

    // Written again, with somebody who is none yet: only theirs end.
    let (session, _) = world.session_of(&with_second_step.id, true).await?;
    let another = world.person(false).await?;
    let both = json!({ "_id": {
        "_type": "Includes", "value": [&with_second_step.id, &another.id],
    }});
    world
        .service
        .update_by(
            find_table("User").ok_or("no User table")?,
            UpdateBy::new(
                both.as_object().cloned().unwrap_or_default(),
                promoted.as_object().cloned().unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(
        world.ends(&with_second_step.id).await?,
        [ended.clone(), None]
    );
    assert_eq!(world.ends(&another.id).await?, std::slice::from_ref(&ended));
    assert_eq!(world.ends(&admin.id).await?, [None]);

    // Taking it away leaves them signed in, as the docs say.
    let demoted = json!({ "isMasterAdmin": false });
    let saved = world.change(&admin, &with_second_step.id, demoted).await?;
    assert_eq!(saved.status, StatusCode::OK, "{saved:?}");
    assert_eq!(
        world.ends(&with_second_step.id).await?,
        [ended, None],
        "{session}"
    );
    Ok(())
}

/// A switch means what it is stored as, however it is sent: making a master admin waits for a
/// confirmation, and a block ends the account's sessions.
async fn a_switch_sent_as_a_word_guards_accounts_as_true_does(world: &World) -> TestResult {
    let admin = world.person(true).await?;
    let on = [
        json!(true),
        json!("true"),
        json!("1"),
        json!("yes"),
        json!(1),
    ];
    for switch in &on {
        let person = world.person(false).await?;
        let made = json!({ "data": {
            "email": format!("made-{}@example.com", person.id), "isMasterAdmin": switch,
        }});
        let asked = world.ask(&admin, Method::POST, "user", made).await?;
        assert!(asked.asks_to_confirm("AdminChange"), "{switch} {asked:?}");
        let promoted = json!({ "isMasterAdmin": switch });
        let asked = world.change(&admin, &person.id, promoted).await?;
        assert!(asked.asks_to_confirm("AdminChange"), "{switch} {asked:?}");

        let blocked = json!({ "isBlocked": switch });
        let blocked = world.change(&admin, &person.id, blocked).await?;
        assert_eq!(blocked.status, StatusCode::OK, "{switch} {blocked:?}");
        let ended = Some("User blocked".to_string());
        assert_eq!(world.ends(&person.id).await?, [ended], "{switch}");
        assert!(world.heard.heard_account_changed(&person.id), "{switch}");
    }
    let made: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "User" WHERE "email" LIKE 'made-%'"#)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(made, 0);
    Ok(())
}

async fn an_account_is_deleted_once_it_is_in_no_project_and_its_person_confirmed(
    world: &World,
) -> TestResult {
    let person = world.person(false).await?;
    let (project, team) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
    )
    .bind(&project)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#,
    )
    .bind(&team)
    .bind(&project)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid, true)"#,
    )
    .bind(&project)
    .bind(&team)
    .bind(&person.id)
    .execute(&world.pool)
    .await?;
    let path = format!("user/{}", person.id);
    let in_a_project = world.ask(&person, Method::DELETE, &path, json!({})).await?;
    assert_eq!(
        (in_a_project.status, in_a_project.message()),
        (
            StatusCode::BAD_REQUEST,
            "You cannot delete your account because you are a member of one or more projects. Please leave all projects before deleting your account."
        ),
        "{in_a_project:?}"
    );
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1::uuid"#)
        .bind(&person.id)
        .execute(&world.pool)
        .await?;
    let asked = world.ask(&person, Method::DELETE, &path, json!({})).await?;
    assert!(asked.asks_to_confirm("DeleteAccount"), "{asked:?}");
    world.confirms(&person).await?;
    let deleted = world.ask(&person, Method::DELETE, &path, json!({})).await?;
    assert_eq!(deleted.status, StatusCode::OK, "{deleted:?}");
    assert!(world.heard.heard_account_changed(&person.id));
    let again = world
        .ask(
            &person,
            Method::POST,
            &format!("{path}/get-item"),
            json!({ "select": { "name": true } }),
        )
        .await?;
    assert_ne!(again.status, StatusCode::OK, "{again:?}");
    Ok(())
}

/// What OneUptime keeps of an account itself is written by nobody else, a master admin whose
/// session confirmed it's theirs included: when it was deleted (deleting one asks first, and not
/// while it is in a project), whether its password is its person's own, and the links it was
/// sent.
async fn what_oneuptime_keeps_of_an_account_is_written_by_nobody_else(world: &World) -> TestResult {
    let admin = world.person(true).await?;
    let person = world.person(false).await?;
    let later = (Utc::now() + TimeDelta::days(365)).to_rfc3339();
    let sign_in = [
        ("isPasswordGenerated", json!(true)),
        ("passwordSalt", json!("another")),
        ("resetPasswordToken", json!("a-token")),
        ("resetPasswordExpires", json!(later)),
        ("magicLinkToken", json!("a-token")),
        ("magicLinkExpires", json!(later)),
    ];
    let mut kept = vec![
        ("deletedAt", json!(Utc::now().to_rfc3339())),
        ("version", json!(7)),
    ];
    kept.extend(sign_in.clone());
    let row = || async {
        let row: TestResult<Value> = Ok(sqlx::query_scalar(
            r#"SELECT to_jsonb("User") FROM "User" WHERE "_id" = $1::uuid"#,
        )
        .bind(&person.id)
        .fetch_one(&world.pool)
        .await?);
        row
    };
    let before = row().await?;
    for has_confirmed in [false, true] {
        if has_confirmed {
            world.confirms(&admin).await?;
        }
        for (column, value) in &kept {
            let edit = json!({ "name": "Renamed", *column: value });
            let refused = world.change(&admin, &person.id, edit).await?;
            let words = format!("User is not allowed to update on {column} column of User. No permission allows it: the column is changed by the server, not by a request.");
            assert_eq!(
                (refused.status, refused.message()),
                (StatusCode::BAD_REQUEST, words.as_str()),
                "{refused:?}"
            );
        }
        for (column, value) in &sign_in {
            let email = format!("kept-{}@example.com", Uuid::new_v4());
            let account = json!({ "data": { "email": email, *column: value } });
            let refused = world.ask(&admin, Method::POST, "user", account).await?;
            let words = format!("User is not allowed to create on {column} column of User. No permission allows it: the column is set by the server, not by a request.");
            assert_eq!(
                (refused.status, refused.message()),
                (StatusCode::BAD_REQUEST, words.as_str()),
                "{refused:?}"
            );
        }
    }
    assert_eq!(row().await?, before);
    Ok(())
}

async fn the_servers_sign_in_settings_wait_for_a_master_admins_confirmation(
    world: &World,
) -> TestResult {
    let admin = world.person(true).await?;
    let other_admin = world.person(true).await?;
    let config = format!("global-config/{GLOBAL_CONFIG_ID}");
    let provider = json!({ "data": {
        "name": "Okta", "description": "SAML", "signatureMethod": "RSA-SHA256",
        "digestMethod": "SHA256", "signOnURL": "https://idp.example.com/sso",
        "issuerURL": "https://idp.example.com", "publicCertificate": "certificate",
        "isEnabled": false,
    }});
    let required = json!({ "data": { "requireTwoFactorAuthForMasterAdmins": true } });
    let settings = [
        json!({ "data": { "smtpHost": "mail.example.com" } }),
        json!({ "data": { "isMasterApiKeyEnabled": true } }),
        json!({ "data": { "requireTwoFactorAuthForMasterAdmins": false } }),
    ];
    for data in &settings {
        let asked = world
            .ask(&admin, Method::PUT, &config, data.clone())
            .await?;
        assert!(asked.asks_to_confirm("AdminChange"), "{data} {asked:?}");
    }
    let asked = world
        .ask(&admin, Method::POST, "global-sso", provider.clone())
        .await?;
    assert!(asked.asks_to_confirm("AdminChange"), "{asked:?}");
    let providers: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "GlobalSSO""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(providers, 0);

    // Requiring a second step only adds one, and asks nothing: every master admin without it is
    // signed out but whoever saved it.
    let turned_on = world.ask(&admin, Method::PUT, &config, required).await?;
    assert_eq!(turned_on.status, StatusCode::OK, "{turned_on:?}");
    assert_eq!(
        world.ends(&other_admin.id).await?,
        [Some("Two factor auth required by admin".to_string())]
    );
    assert_eq!(world.ends(&admin.id).await?, [None]);

    world.confirms(&admin).await?;
    for data in &settings {
        let saved = world
            .ask(&admin, Method::PUT, &config, data.clone())
            .await?;
        assert_eq!(saved.status, StatusCode::OK, "{data} {saved:?}");
    }
    let openid = json!({ "data": {
        "name": "Keycloak", "description": "OpenID Connect", "issuerURL": "https://id.example.com",
        "discoveryURL": "https://id.example.com/.well-known/openid-configuration",
        "clientId": "oneuptime", "clientSecret": "a secret", "scopes": "openid email profile",
        "emailClaimName": "email", "nameClaimName": "name", "isEnabled": false,
    }});
    for (api, provider) in [("global-sso", provider), ("global-oidc", openid)] {
        let created = world.ask(&admin, Method::POST, api, provider).await?;
        assert_eq!(created.status, StatusCode::OK, "{created:?}");
        let id = created.body["_id"].as_str().ok_or("the provider's ID")?;
        let (path, name) = (format!("{api}/{id}"), json!({ "select": { "name": true } }));
        // One that is there is changed and deleted by a master admin who confirmed, and no other.
        let another = world.person(true).await?;
        let renamed = json!({ "data": { "name": "Renamed" } });
        for method in [Method::PUT, Method::DELETE] {
            let asked = world.ask(&another, method, &path, renamed.clone()).await?;
            assert!(asked.asks_to_confirm("AdminChange"), "{path} {asked:?}");
        }
        let read = format!("{path}/get-item");
        let kept = world.ask(&another, Method::POST, &read, name).await?;
        assert_eq!(kept.body["name"], created.body["name"], "{kept:?}");
        world.confirms(&another).await?;
        for method in [Method::PUT, Method::DELETE] {
            let done = world.ask(&another, method, &path, renamed.clone()).await?;
            assert_eq!(done.status, StatusCode::OK, "{path} {done:?}");
        }
    }
    Ok(())
}

/// Adding people to teams without an invitation is a decision about the whole server (#14611):
/// a master admin's, in a session of theirs that has confirmed it's them. Nobody who runs a
/// project turns it on, and no API key does, the server's own included.
async fn adding_people_without_an_invitation_is_a_confirmed_master_admins_to_turn_on(
    world: &World,
) -> TestResult {
    let (admin, owner) = (world.person(true).await?, world.person(false).await?);
    let config = format!("global-config/{GLOBAL_CONFIG_ID}");
    let switch = |on: bool| json!({ "data": { "addTeamMembersWithoutInvitation": on } });
    let is_on = || async {
        let on: bool = sqlx::query_scalar(
            r#"SELECT "addTeamMembersWithoutInvitation" FROM "GlobalConfig" WHERE "_id" = $1::uuid"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_one(&world.pool)
        .await?;
        TestResult::Ok(on)
    };
    assert!(!is_on().await?, "off until somebody turns it on");

    // The owner of a project, and that project's API key with an owner's rights.
    let (project, team) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let (project_key, master_key) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    sqlx::query(
        r#"WITH project AS (
             INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Theirs', $1)
           ), team AS (
             INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
             VALUES ($2::uuid, 1, $1::uuid, 'Owners', $2)
           ), right_of_team AS (
             INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
             VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, 'ProjectOwner', false)
           ), member AS (
             INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
             VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid, true)
           ), key AS (
             INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
             VALUES (gen_random_uuid(), 1, $1::uuid, 'Provisioning', $1, now() + interval '1 day', $4, true)
             RETURNING "_id"
           )
           INSERT INTO "ApiKeyPermission" ("_id", "version", "apiKeyId", "projectId", "permission", "isBlockPermission")
           SELECT gen_random_uuid(), 1, key."_id", $1::uuid, 'ProjectOwner', false FROM key"#,
    )
    .bind(&project)
    .bind(&team)
    .bind(&owner.id)
    .bind(ou_crypto::legacy_hash_bare(&project_key, SECRET))
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = true, "masterApiKey" = $2
           WHERE "_id" = $1::uuid"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(ou_crypto::legacy_hash_bare(&master_key, SECRET))
    .execute(&world.pool)
    .await?;

    // Confirming it's them gives the owner no more than they have.
    world.confirms(&owner).await?;
    let by_the_owner = world
        .ask(&owner, Method::PUT, &config, switch(true))
        .await?;
    let by_their_key = world
        .ask_with_key(&project_key, Method::PUT, &config, switch(true))
        .await?;
    for refused in [&by_the_owner, &by_their_key] {
        assert!(refused.status.is_client_error(), "{refused:?}");
        assert!(!refused.asks_to_confirm("AdminChange"), "{refused:?}");
    }
    // The master API key is root in every project, but it is nobody who could confirm.
    let by_the_master_key = world
        .ask_with_key(&master_key, Method::PUT, &config, switch(true))
        .await?;
    assert_eq!(
        by_the_master_key.status,
        StatusCode::BAD_REQUEST,
        "{by_the_master_key:?}"
    );
    let asked = world
        .ask(&admin, Method::PUT, &config, switch(true))
        .await?;
    assert!(asked.asks_to_confirm("AdminChange"), "{asked:?}");
    assert!(!is_on().await?, "nobody has turned it on yet");

    world.confirms(&admin).await?;
    let saved = world
        .ask(&admin, Method::PUT, &config, switch(true))
        .await?;
    assert_eq!(saved.status, StatusCode::OK, "{saved:?}");
    assert!(is_on().await?);

    // Going back to invitations takes nothing from anybody, so it asks nothing.
    let another = world.person(true).await?;
    let turned_off = world
        .ask(&another, Method::PUT, &config, switch(false))
        .await?;
    assert_eq!(turned_off.status, StatusCode::OK, "{turned_off:?}");
    assert!(!is_on().await?);
    Ok(())
}

/// While single sign-on manages how somebody signs in - every project they are in requires it
/// and manages their sign-in - no password is set for them and no authenticator app added,
/// confirmed or not (Node's `SsoManagedSignIn.assertMayChangeLocalSignIn`).
async fn no_password_or_app_is_added_while_single_sign_on_manages_the_sign_in(
    world: &World,
) -> TestResult {
    const REFUSAL: &str = "Your organization signs you in with single sign-on (SSO), so your password, passkeys and two-factor authentication are managed by your identity provider, not by OneUptime.";
    let app = json!({ "data": { "name": "My phone" } });
    let apps = |person: &Person| {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT count(*) FROM "UserTotpAuth" WHERE "userId" = $1::uuid"#,
        )
        .bind(person.id.clone())
        .fetch_one(&world.pool)
    };
    let person = world.person(false).await?;
    let (project, team) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireSsoForLogin", "manageSignInWithSso")
        VALUES ($1::uuid, 1, $1, $1, true, true)"#,
    )
    .bind(&project)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#,
    )
    .bind(&team)
    .bind(&project)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid, true)"#,
    )
    .bind(&project)
    .bind(&team)
    .bind(&person.id)
    .execute(&world.pool)
    .await?;
    // Told so before they are asked to confirm that it's them.
    let refused = world
        .ask(&person, Method::POST, "user-totp-auth", app.clone())
        .await?;
    assert_eq!(
        (refused.status, refused.message()),
        (StatusCode::BAD_REQUEST, REFUSAL),
        "{refused:?}"
    );
    world.confirms(&person).await?;
    let refused = world
        .change(&person, &person.id, json!({ "password": NEW_PASSWORD }))
        .await?;
    assert_eq!(
        (refused.status, refused.message()),
        (StatusCode::BAD_REQUEST, REFUSAL),
        "{refused:?}"
    );
    // The password the account had is still the one it has.
    assert!(world.password_and_links(&person.id).await?.0);
    assert_eq!(apps(&person).await?, 0);

    // A blocked project signs nobody in: what its people sign in with is theirs again.
    let block = async |is_blocked: bool| {
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = $2 WHERE "_id" = $1::uuid"#)
            .bind(&project)
            .bind(is_blocked)
            .execute(&world.pool)
            .await
    };
    for (is_blocked, status) in [(true, StatusCode::OK), (false, StatusCode::BAD_REQUEST)] {
        block(is_blocked).await?;
        let answer = world
            .ask(&person, Method::POST, "user-totp-auth", app.clone())
            .await?;
        assert_eq!(answer.status, status, "{is_blocked} {answer:?}");
        assert_eq!(apps(&person).await?, 1);
    }

    sqlx::query(r#"UPDATE "Project" SET "manageSignInWithSso" = false WHERE "_id" = $1::uuid"#)
        .bind(&project)
        .execute(&world.pool)
        .await?;
    let added = world
        .ask(&person, Method::POST, "user-totp-auth", app)
        .await?;
    assert_eq!(added.status, StatusCode::OK, "{added:?}");
    assert_eq!(apps(&person).await?, 2);
    Ok(())
}

/// One database for every scene: each signs in people of its own.
#[tokio::test]
async fn changes_to_how_people_sign_in_wait_for_a_confirmation_and_end_what_they_end() -> TestResult
{
    let Some(world) = world().await? else {
        return Ok(());
    };
    a_password_waits_for_a_confirmation_and_ends_what_was_given_under_the_old_one(&world).await?;
    a_new_address_waits_for_a_confirmation_but_a_saved_profile_does_not(&world).await?;
    what_moves_or_locks_an_account_ends_a_change_of_address_that_waits(&world).await?;
    a_new_address_is_asked_for_five_times_an_hour(&world).await?;
    an_address_an_admin_or_an_identity_provider_writes_is_not_counted(&world).await?;
    a_server_without_email_refuses_a_persons_new_address(&world).await?;
    two_factor_authentication_is_its_owners_to_switch(&world).await?;
    a_master_admins_changes_to_accounts_wait_for_theirs(&world).await?;
    whoever_is_made_a_master_admin_signs_in_again(&world).await?;
    a_switch_sent_as_a_word_guards_accounts_as_true_does(&world).await?;
    an_account_is_deleted_once_it_is_in_no_project_and_its_person_confirmed(&world).await?;
    what_oneuptime_keeps_of_an_account_is_written_by_nobody_else(&world).await?;
    no_password_or_app_is_added_while_single_sign_on_manages_the_sign_in(&world).await?;
    the_servers_sign_in_settings_wait_for_a_master_admins_confirmation(&world).await?;
    adding_people_without_an_invitation_is_a_confirmed_master_admins_to_turn_on(&world).await
}

#[derive(Debug)]
struct FullSeatCap(&'static str);

#[async_trait]
impl UserSeatLimitChecker for FullSeatCap {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        Err(DbError::BadData(self.0.to_string()))
    }
}

/// `#16133`: `AccountWriteHooks::on_before_create` enforces the Enterprise seat limit
/// on `POST /api/user` AND on `InteractionProps::root()` creates (e.g. team invitations).
#[tokio::test]
async fn seat_limit_checker_blocks_user_create_even_as_root() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    const SEAT_MSG: &str = "Your Enterprise license has reached its user seat limit.";
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_seat_limit_checker(Arc::new(FullSeatCap(SEAT_MSG)));
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let user_table = find_table("User").ok_or("User table")?;

    // 1. Root create (mirrors TeamMember invite creating an unclaimed placeholder User).
    let mut root_data = serde_json::Map::new();
    root_data.insert("email".to_string(), json!("root-invite@example.com"));
    root_data.insert("slug".to_string(), json!("root-invite"));
    let root_err = service
        .create_with(
            user_table,
            CreateBy::new(root_data, InteractionProps::root()),
        )
        .await
        .err()
        .ok_or("root create must be refused when seat limit is reached")?;
    assert_eq!(root_err.to_string(), SEAT_MSG);

    // 2. Master admin create (`POST /api/user`).
    let mut admin_data = serde_json::Map::new();
    admin_data.insert("email".to_string(), json!("admin-created@example.com"));
    admin_data.insert("slug".to_string(), json!("admin-created"));
    let admin_err = service
        .create_with(
            user_table,
            CreateBy::new(
                admin_data,
                InteractionProps::master_admin(Some(&Uuid::new_v4().to_string())),
            ),
        )
        .await
        .err()
        .ok_or("master admin create must be refused when seat limit is reached")?;
    assert_eq!(admin_err.to_string(), SEAT_MSG);

    let count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0, "no User row may be inserted when seat cap blocks");
    Ok(())
}

#[tokio::test]
async fn global_config_singleton_rejects_api_create_delete_and_ignores_shadow_rows() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let admin = world.person(true).await?;
    let member = world.person(false).await?;
    let master_key = Uuid::new_v4().to_string();
    let master_key_hash = ou_crypto::legacy_hash_bare(&master_key, SECRET);

    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "isMasterApiKeyEnabled" = true,
               "masterApiKey" = $2,
               "requireTwoFactorAuthForMasterAdmins" = true,
               "requireSsoForLogin" = true,
               "disableUserProjectCreation" = true,
               "blockedEmailDomains" = 'blocked.example'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(&master_key_hash)
    .execute(&world.pool)
    .await?;

    let shadow_payload = json!({
        "data": {
            "disableSignup": true,
            "requireTwoFactorAuthForMasterAdmins": false,
            "requireSsoForLogin": false,
            "disableUserProjectCreation": false,
        }
    });
    let singleton_path = format!("global-config/{GLOBAL_CONFIG_ID}");
    let delete_item_path = format!("{singleton_path}/delete-item");

    // 1. Unconfirmed master admin cannot create or delete GlobalConfig.
    for (method, path, body) in [
        (Method::POST, "global-config", shadow_payload.clone()),
        (Method::DELETE, singleton_path.as_str(), json!({})),
        (Method::POST, delete_item_path.as_str(), json!({})),
    ] {
        let refused = world.ask(&admin, method, path, body).await?;
        assert!(
            refused.status.is_client_error(),
            "unconfirmed admin {path} must fail with 4xx: {refused:?}"
        );
    }

    // 2. Confirmed master admin still cannot create or delete GlobalConfig.
    world.confirms(&admin).await?;
    for (method, path, body) in [
        (Method::POST, "global-config", shadow_payload.clone()),
        (Method::DELETE, singleton_path.as_str(), json!({})),
        (Method::POST, delete_item_path.as_str(), json!({})),
    ] {
        let refused = world.ask(&admin, method, path, body).await?;
        assert!(
            refused.status.is_client_error(),
            "confirmed admin {path} must fail with 4xx: {refused:?}"
        );
    }

    // 3. Master API Key cannot create, delete, or disable 2FA on GlobalConfig.
    for (method, path, body) in [
        (Method::POST, "global-config", shadow_payload),
        (Method::DELETE, singleton_path.as_str(), json!({})),
        (Method::POST, delete_item_path.as_str(), json!({})),
        (
            Method::PUT,
            singleton_path.as_str(),
            json!({ "data": { "requireTwoFactorAuthForMasterAdmins": false } }),
        ),
    ] {
        let refused = world.ask_with_key(&master_key, method, path, body).await?;
        assert!(
            refused.status.is_client_error(),
            "master API key {path} must fail with 4xx: {refused:?}"
        );
    }

    let live_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "GlobalConfig" WHERE "deletedAt" IS NULL"#)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(
        live_count, 1,
        "only the nil singleton GlobalConfig may exist"
    );

    // 4. Even if a stray newer GlobalConfig row exists with all protections turned off,
    // all security readers remain pinned to the nil singleton row.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "version", "createdAt", "updatedAt",
               "disableSignup", "requireTwoFactorAuthForMasterAdmins", "requireSsoForLogin",
               "disableUserProjectCreation", "blockedEmailDomains"
           ) VALUES (
               $1, 1, NOW() + interval '1 hour', NOW() + interval '1 hour',
               true, false, false, false, ''
           )"#,
    )
    .bind(Uuid::new_v4())
    .execute(&world.pool)
    .await?;

    // 4a. `is_master_admin_two_factor_required` still refuses disabling master admin 2FA.
    sqlx::query(r#"UPDATE "User" SET "enableTwoFactorAuth" = true WHERE "_id" = $1::uuid"#)
        .bind(&admin.id)
        .execute(&world.pool)
        .await?;
    let keep_2fa = world
        .change(&admin, &admin.id, json!({ "enableTwoFactorAuth": false }))
        .await?;
    assert_eq!(keep_2fa.status, StatusCode::BAD_REQUEST, "{keep_2fa:?}");

    // 4b. `assert_may_change_local_sign_in` still enforces singleton `requireSsoForLogin = true`.
    world.confirms(&member).await?;
    let sso_locked = world
        .change(&member, &member.id, json!({ "password": NEW_PASSWORD }))
        .await?;
    assert_eq!(sso_locked.status, StatusCode::BAD_REQUEST, "{sso_locked:?}");
    assert!(
        sso_locked.message().contains("single sign-on"),
        "{sso_locked:?}"
    );

    // 4c. `PgAuthResolver::global_require_sso` still rejects non-SSO project requests.
    let project_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1::uuid, 1, 'Pinned', $1)"#,
    )
    .bind(&project_id)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1::uuid, 1, $2::uuid, 'Members', $1)"#,
    )
    .bind(&team_id)
    .bind(&project_id)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, 'ProjectOwner', false)"#,
    )
    .bind(&project_id)
    .bind(&team_id)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid, true)"#,
    )
    .bind(&project_id)
    .bind(&team_id)
    .bind(&member.id)
    .execute(&world.pool)
    .await?;

    let fresh_resolver = PgAuthResolver::with_signing_key(
        world.pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        SECRET.to_string(),
    );
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_str(&format!("Bearer {}", member.token))?,
    );
    headers.insert("tenantid", http::HeaderValue::from_str(&project_id)?);
    let auth_input = ou_base_api::auth::AuthRequestInput {
        path_params: std::collections::HashMap::new(),
        query_params: std::collections::HashMap::new(),
        headers,
        body: None,
    };
    let sso_err = ou_base_api::auth::authenticate_request(&fresh_resolver, &auth_input)
        .await
        .err()
        .ok_or(
            "non-SSO session must fail with SsoRequired while singleton requireSsoForLogin is true, ignoring newer shadow row",
        )?;
    assert!(
        matches!(sso_err, DbError::SsoRequired(_)),
        "expected SsoRequired from pinned singleton requireSsoForLogin, got: {sso_err:?}"
    );

    // 4d. `blocked_email_domains` still reads singleton `blockedEmailDomains`.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = false WHERE "_id" = $1::uuid"#)
        .bind(GLOBAL_CONFIG_ID)
        .execute(&world.pool)
        .await?;
    let blocked_email = world
        .change(
            &member,
            &member.id,
            json!({ "email": "person@blocked.example" }),
        )
        .await?;
    assert_eq!(
        blocked_email.status,
        StatusCode::BAD_REQUEST,
        "{blocked_email:?}"
    );

    Ok(())
}

/// Live PostgreSQL regression test for `#21691` and `#21703`:
/// - A passwordless (`isPasswordGenerated: true`) user signed in with a `SignInLink` session or
///   reauthenticated via `Google` (`signInAgain.reauthenticatedAt`) can update their password,
///   change email, create a TOTP authenticator, delete their account, and (as master admin)
///   update `GlobalConfig` / `GlobalSSO` without a Valkey confirmation entry.
/// - `User.language` is normalized on create/update and unsupported values return 400; empty
///   `password` (`""` or `{ "_type": "HashedString", "value": "" }`) returns 400 `"Password is required."`.
#[tokio::test]
async fn passwordless_sign_in_again_and_language_password_validation_live() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };

    // 1. Seed a passwordless user (`isPasswordGenerated = true`) with a fresh SignInLink session.
    let uid = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password",
             "isPasswordGenerated", "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1::uuid, 1, 'Magic User', $1 || '@example.com', $1, 'generated',
             true, false, false, true)"#,
    )
    .bind(&uid)
    .execute(&world.pool)
    .await?;
    let (link_session, link_token) = world.session_of(&uid, false).await?;
    sqlx::query(
        r#"UPDATE "UserSession"
           SET "additionalInfo" = '{"signInMethod":"Sign-in link"}'::jsonb
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&link_session)
    .execute(&world.pool)
    .await?;
    let magic_person = Person {
        id: uid.clone(),
        session: link_session.clone(),
        token: link_token,
    };

    // Creating a TOTP app succeeds immediately on the fresh SignInLink session (no Valkey key).
    let totp = world
        .ask(
            &magic_person,
            Method::POST,
            "user-totp-auth",
            json!({ "data": { "name": "My App" } }),
        )
        .await?;
    assert_eq!(totp.status, StatusCode::OK, "{totp:?}");

    // Changing email succeeds on the fresh SignInLink session.
    let email_change = world
        .change(
            &magic_person,
            &magic_person.id,
            json!({ "email": "magic-moved@example.com" }),
        )
        .await?;
    assert_eq!(email_change.status, StatusCode::OK, "{email_change:?}");

    // Language normalization & validation + empty password refusal (#21703).
    let lang_ok = world
        .change(
            &magic_person,
            &magic_person.id,
            json!({ "language": "de-AT" }),
        )
        .await?;
    assert_eq!(lang_ok.status, StatusCode::OK, "{lang_ok:?}");
    let stored_lang: Option<String> =
        sqlx::query_scalar(r#"SELECT "language" FROM "User" WHERE "_id" = $1::uuid"#)
            .bind(&magic_person.id)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(stored_lang.as_deref(), Some("de"));

    let lang_clear = world
        .change(&magic_person, &magic_person.id, json!({ "language": "" }))
        .await?;
    assert_eq!(lang_clear.status, StatusCode::OK, "{lang_clear:?}");
    let cleared_lang: Option<String> =
        sqlx::query_scalar(r#"SELECT "language" FROM "User" WHERE "_id" = $1::uuid"#)
            .bind(&magic_person.id)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(cleared_lang, None);

    let lang_bad = world
        .change(
            &magic_person,
            &magic_person.id,
            json!({ "language": "English" }),
        )
        .await?;
    assert_eq!(lang_bad.status, StatusCode::BAD_REQUEST, "{lang_bad:?}");

    for empty_pw in [json!(""), json!({ "_type": "HashedString", "value": "" })] {
        let pw_empty = world
            .change(
                &magic_person,
                &magic_person.id,
                json!({ "password": empty_pw }),
            )
            .await?;
        assert_eq!(pw_empty.status, StatusCode::BAD_REQUEST, "{pw_empty:?}");
        assert_eq!(pw_empty.body["error"], json!("Password is required."));
    }

    // Setting a real first password succeeds on the fresh SignInLink session.
    let set_pw = world
        .change(
            &magic_person,
            &magic_person.id,
            json!({ "password": NEW_PASSWORD }),
        )
        .await?;
    assert_eq!(set_pw.status, StatusCode::OK, "{set_pw:?}");

    // 2. Passwordless master admin signed in with Google + fresh `signInAgain.reauthenticatedAt`
    //    can update `GlobalConfig` and delete a passwordless account without Valkey confirmation.
    let admin_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password",
             "isPasswordGenerated", "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1::uuid, 1, 'SSO Admin', $1 || '@example.com', $1, 'generated',
             true, true, false, true)"#,
    )
    .bind(&admin_id)
    .execute(&world.pool)
    .await?;
    let (google_session, google_token) = world.session_of(&admin_id, true).await?;
    let now_iso = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        r#"UPDATE "UserSession"
           SET "createdAt" = now() - interval '2 hours',
               "additionalInfo" = jsonb_build_object(
                   'signInMethod', 'Google',
                   'signInAgain', jsonb_build_object('reauthenticatedAt', $2::text)
               )
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&google_session)
    .bind(&now_iso)
    .execute(&world.pool)
    .await?;
    let google_admin = Person {
        id: admin_id,
        session: google_session,
        token: google_token,
    };

    let gc_update = world
        .ask(
            &google_admin,
            Method::PUT,
            &format!("global-config/{GLOBAL_CONFIG_ID}"),
            json!({ "data": { "smtpHost": "smtp.example.com" } }),
        )
        .await?;
    assert_eq!(gc_update.status, StatusCode::OK, "{gc_update:?}");

    // Passwordless account deletion on a fresh SignInLink session succeeds.
    let del_uid = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password",
             "isPasswordGenerated", "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1::uuid, 1, 'Delete Me', $1 || '@example.com', $1, 'generated',
             true, false, false, true)"#,
    )
    .bind(&del_uid)
    .execute(&world.pool)
    .await?;
    let (del_session, del_token) = world.session_of(&del_uid, false).await?;
    sqlx::query(
        r#"UPDATE "UserSession"
           SET "additionalInfo" = '{"signInMethod":"Sign-in link"}'::jsonb
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&del_session)
    .execute(&world.pool)
    .await?;
    let del_person = Person {
        id: del_uid.clone(),
        session: del_session,
        token: del_token,
    };
    let deleted = world
        .ask(
            &del_person,
            Method::DELETE,
            &format!("user/{del_uid}"),
            json!({}),
        )
        .await?;
    assert_eq!(deleted.status, StatusCode::OK, "{deleted:?}");

    Ok(())
}
