//! A new password signs everybody out of its account, and so it does whoever is signing in just
//! then: a sign-in that began with the password from before, or with a link that was sent before,
//! gets no session any more. A session made a moment later would be one that the new password did
//! not end. The same holds on a private status page, dashboard or form.

use crate::common::{user, App, Idp, TestResult, SECRET};
use crate::private_answers::{route, seed, sign_in, DASHBOARD, FORM, STATUS_PAGE};
use crate::private_links;
use crate::second_step_codes::{now, sets_up_an_app, APP_CODE};
use axum::http::{header, StatusCode};
use chrono::{Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::crypto_tokens::generate_totp_code;
use ou_auth::router::{IdentityStore, PrivateResourceKind, PrivateUserLink};
use ou_auth::testing::SET_MEANWHILE;
use ou_testkit::until_a_statement_waits;
use serde_json::json;
use uuid::Uuid;

const ADA: &str = "ada@example.com";
const CHANGED: &str = "Your password was changed while you were signing in. Sign in again.";

fn password() -> String {
    ["The", "One", "From", "Before", "1"].join("-")
}

async fn a_sign_in_under_way_ends_with_the_password_it_began_with() -> TestResult {
    let app = App::new()?;
    for (by_link, with_a_code) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = format!("by link: {by_link}, with a code: {with_a_code}");
        let email = format!("{by_link}-{with_a_code}@example.com");
        let link = Uuid::new_v4().to_string();
        let mut ada = user(&email, &password())?;
        ada.enable_two_factor_auth = with_a_code;
        ada.magic_link_token = Some(hash_link_token(&link, SECRET));
        ada.magic_link_expires_at = Some(Utc::now() + Duration::minutes(15));
        let ada = app.store.upsert_user(ada).await?;
        let mut data = if by_link {
            json!({ "magicLinkToken": link })
        } else {
            json!({ "email": email, "password": password() })
        };
        let mut asked = if by_link {
            "/api/identity/login-with-magic-link"
        } else {
            "/api/identity/login"
        };
        if with_a_code {
            let secret = sets_up_an_app(&app, &ada.id, true).await?;
            data["code"] = json!(generate_totp_code(&secret, now()?)?);
            asked = APP_CODE;
        }

        app.store.set_passwords_before_sessions(true);
        let answered = app.post(asked, json!({ "data": data })).await;
        app.store.set_passwords_before_sessions(false);
        let (status, headers, answer) = answered?;
        let refused = (StatusCode::BAD_REQUEST, json!({ "message": CHANGED }));
        assert_eq!((status, answer), refused, "{case}");
        assert!(!headers.contains_key(header::SET_COOKIE), "{case}");
        let left = app.store.list_user_sessions(&ada.id).await?;
        assert!(left.is_empty(), "{case}: {left:?}");
        assert_eq!(app.account(&email).await?.password_hash, SET_MEANWHILE);
    }
    Ok(())
}

/// What a project's own single sign-on goes by is its provider, whom a new password says nothing
/// of: it signs its person in all the same.
async fn single_sign_on_goes_on_beside_a_new_password() -> TestResult {
    let (app, idp) = (App::new()?, Idp::new()?);
    app.seed_project_saml(&idp, 10);
    app.knows(ADA).await?;
    app.store.set_passwords_before_sessions(true);
    let (status, _, page) = app.saml_sign_in(&idp, ADA).await?;
    assert_eq!(status, StatusCode::FOUND, "{page:?}");
    let ada = app.account(ADA).await?;
    assert_eq!(ada.password_hash, SET_MEANWHILE);
    assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 1);
    Ok(())
}

/// How many sessions of the page's readers are live, where the store is over PostgreSQL.
async fn live_reader_sessions(app: &App) -> Result<Option<i64>, sqlx::Error> {
    let Some(postgres) = app.store.postgres() else {
        return Ok(None);
    };
    let live = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "StatusPagePrivateUserSession" WHERE NOT "isRevoked")
                + (SELECT COUNT(*) FROM "DashboardPrivateUserSession" WHERE NOT "isRevoked")
                + (SELECT COUNT(*) FROM "FormPrivateUserSession" WHERE NOT "isRevoked")"#,
    );
    live.fetch_one(postgres.pool()).await.map(Some)
}

async fn a_readers_sign_in_under_way_ends_with_the_password_it_began_with() -> TestResult {
    let (app, idp) = (App::new()?, Idp::new()?);
    for (kind, resource_id) in [
        (PrivateResourceKind::StatusPage, STATUS_PAGE),
        (PrivateResourceKind::Dashboard, DASHBOARD),
        (PrivateResourceKind::Form, FORM),
    ] {
        seed(&app, &idp, kind, resource_id).await?;
        app.store.set_passwords_before_sessions(true);
        let answered = sign_in(&app, kind, resource_id).await;
        app.store.set_passwords_before_sessions(false);
        let (status, headers, answer) = answered?;
        let refused = (StatusCode::BAD_REQUEST, json!({ "message": CHANGED }));
        assert_eq!((status, answer), refused, "{kind:?}");
        assert!(!headers.contains_key(header::SET_COOKIE), "{kind:?}");
        let live = live_reader_sessions(&app).await?;
        assert!(live.is_none_or(|live| live == 0), "{kind:?}: {live:?}");
    }

    let (kind, page) = (PrivateResourceKind::StatusPage, Uuid::new_v4().to_string());
    let url = "https://status.example.com/";
    let reader = private_links::seed(&app, kind, &page, url, true).await?;
    let token = Uuid::new_v4().to_string();
    let hash = hash_link_token(&token, SECRET);
    let soon = Utc::now() + Duration::minutes(15);
    app.store
        .keep_private_user_link(kind, &reader.id, PrivateUserLink::SignIn, &hash, soon)
        .await?
        .ok_or("nobody to send the link to")?;
    let asked = route(kind, "login-with-magic-link", &page);
    app.store.set_passwords_before_sessions(true);
    let (status, headers, answer) = app.post(&asked, json!({ "token": token })).await?;
    let refused = (StatusCode::BAD_REQUEST, json!({ "message": CHANGED }));
    assert_eq!((status, answer), refused);
    assert!(!headers.contains_key(header::SET_COOKIE));
    let live = live_reader_sessions(&app).await?;
    assert!(live.is_none_or(|live| live == 0), "{live:?}");
    Ok(())
}

/// Two writes at the same moment wait for each other: the new password is there before the session
/// is made, which is refused then, or it finds the session and ends it.
#[tokio::test]
async fn no_session_slips_in_beside_a_new_password() -> TestResult {
    let signs_in_beside = async {
        let app = App::new()?;
        let ada = app.store.upsert_user(user(ADA, &password())?).await?;
        let postgres = app.store.postgres().ok_or("no PostgreSQL")?;
        let pool = postgres.pool();
        let login = || json!({ "data": { "email": ADA, "password": password() } });

        let mut change = pool.begin().await?;
        sqlx::query(r#"UPDATE "User" SET "password" = $1 WHERE "_id" = $2::uuid"#)
            .bind(SET_MEANWHILE)
            .bind(&ada.id)
            .execute(&mut *change)
            .await?;
        let (answered, changed) = tokio::join!(app.post("/api/identity/login", login()), async {
            until_a_statement_waits(pool).await?;
            change.commit().await?;
            TestResult::Ok(())
        });
        changed?;
        let (status, _, answer) = answered?;
        let refused = (StatusCode::BAD_REQUEST, json!({ "message": CHANGED }));
        assert_eq!((status, answer), refused);
        assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());

        // The other way round: what a session that is being made holds, and the session.
        app.store.upsert_user(ada.clone()).await?;
        let (status, _, answer) = app.post("/api/identity/login", login()).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let mut session = pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "User" WHERE "_id" = $1::uuid FOR SHARE"#)
            .bind(&ada.id)
            .execute(&mut *session)
            .await?;
        sqlx::query(
            r#"INSERT INTO "UserSession" SELECT (jsonb_populate_record(s,
                 jsonb_build_object('_id', gen_random_uuid(), 'refreshToken', 'another'))).*
               FROM "UserSession" s WHERE s."userId" = $1::uuid AND NOT s."isRevoked""#,
        )
        .bind(&ada.id)
        .execute(&mut *session)
        .await?;
        let mut changed = ada.clone();
        changed.password_hash = SET_MEANWHILE.to_string();
        let (set, made) = tokio::join!(
            app.store
                .set_password_and_end_sessions(&ada, &changed, None),
            async {
                until_a_statement_waits(pool).await?;
                session.commit().await?;
                TestResult::Ok(())
            }
        );
        made?;
        assert!(set?);
        let left = app.store.list_user_sessions(&ada.id).await?;
        assert!(left.is_empty(), "{left:?}");
        TestResult::Ok(())
    };
    ou_auth::testing::postgres(signs_in_beside).await
}

ou_auth::twin_tests!(
    a_sign_in_under_way_ends_with_the_password_it_began_with,
    single_sign_on_goes_on_beside_a_new_password,
    a_readers_sign_in_under_way_ends_with_the_password_it_began_with,
);
