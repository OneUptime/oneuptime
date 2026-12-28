//! Somebody's first sign-in through a provider makes their account and joins them to its teams:
//! however long the name their provider gives, and however many of their sign-ins come at once.

use crate::common::{App, Idp, TestResult, HOST, PROJECT, SECRET, TEAM};
use crate::oidc_checks::{
    finish_on_page, project_provider, start, Es256, Fallible, Provider, TOKEN,
};
use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_auth::router::{IdentityStore, OidcProviderConfig, PrivateResourceKind, PrivateUserRecord};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// Longer than the 50 characters an account's name holds, with a blank where it is cut.
pub const LONG_NAME: &str =
    "Augusta Ada Byron King-Noel, Countess of Lovelace and Baroness Wentworth";
/// What an account holds of it.
pub const SHORTENED: &str = "Augusta Ada Byron King-Noel, Countess of Lovelace";

/// Signs `email` in through `provider`, who calls them `name`: the answer's status, and its page.
pub async fn oidc_sign_in(
    app: &App,
    idp: &Provider,
    es256: &Es256,
    provider: &OidcProviderConfig,
    (email, name): (&str, &str),
) -> Fallible<(StatusCode, String)> {
    let id = &provider.id;
    let started = start(app, &format!("/api/identity/oidc/{PROJECT}/{id}")).await?;
    let now = Utc::now().timestamp();
    let id_token = es256.sign(&json!({
        "iss": "https://idp.example.com",
        "sub": email,
        "aud": "client-1",
        "exp": now + 300,
        "iat": now,
        "nonce": started.nonce,
        "email": email,
        "email_verified": true,
        "name": name,
    }))?;
    idp.set(
        TOKEN,
        &json!({ "id_token": id_token, "access_token": "at-1" }),
    )?;
    let callback = format!("/api/identity/oidc-callback/{PROJECT}/{id}");
    let (status, _, page) = finish_on_page(app, &callback, &started).await?;
    Ok((status, page))
}

/// The account holds as much of the name as fits, as it does of one a SAML provider gives.
async fn a_name_too_long_for_an_account_is_cut_and_signs_its_owner_in() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let app = App::with_fetcher(config, idp.clone())?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let provider = project_provider("https://idp.example.com");
    app.store.seed_oidc_provider(provider.clone());
    // Each clef takes two of the 50: the one that would be the 50th and 51st stays out whole.
    let clefs = format!("a{}", "\u{1D11E}".repeat(30));
    let fitting = format!("a{}", "\u{1D11E}".repeat(24));
    for (email, name, kept) in [
        ("ada@example.com", LONG_NAME, SHORTENED),
        ("clara@example.com", clefs.as_str(), fitting.as_str()),
        ("bo@example.com", "  Bo  ", "Bo"),
    ] {
        let (status, page) = oidc_sign_in(&app, &idp, &es256, &provider, (email, name)).await?;
        assert_eq!(status, StatusCode::FOUND, "{name}: {page}");
        assert_eq!(app.account(email).await?.name, kept);
    }
    Ok(())
}

/// The same person's browser may open several tabs that all sign in: each gets in, to the one
/// account, which is in the provider's team once.
async fn first_sign_ins_at_the_same_moment_all_let_their_person_in() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    for email in ["ada@example.com", "bo@example.com", "cy@example.com"] {
        let (one, two, three, four) = tokio::join!(
            app.saml_sign_in(&idp, email),
            app.saml_sign_in(&idp, email),
            app.saml_sign_in(&idp, email),
            app.saml_sign_in(&idp, email),
        );
        for answer in [one, two, three, four] {
            let (status, _, body) = answer?;
            let body = String::from_utf8_lossy(&body);
            assert_eq!(status, StatusCode::FOUND, "{email}: {body}");
        }
        let account = app.account(email).await?;
        if let Some(store) = app.store.postgres() {
            let memberships: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM "TeamMember" WHERE "userId" = $1::uuid"#,
            )
            .bind(&account.id)
            .fetch_one(store.pool())
            .await?;
            assert_eq!(memberships, 1, "{email}");
        }
    }
    Ok(())
}

/// A reader who comes in through the provider of a status page, a dashboard or a form is added to
/// it once, as single sign-on's: they have no password, and no invitation is meant for them. One
/// who was invited before stays as they are.
async fn a_pages_reader_is_added_once_as_single_sign_ons() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    for place in app.seed_saml_of_every_kind(&idp).iter().skip(2) {
        let resource = place.owner.as_deref().ok_or("no page")?;
        let (kind, table, owner) = match place.acs.split('/').nth(3) {
            Some("status-page-idp-login") => (
                PrivateResourceKind::StatusPage,
                "StatusPagePrivateUser",
                "statusPageId",
            ),
            Some("dashboard-idp-login") => (
                PrivateResourceKind::Dashboard,
                "DashboardPrivateUser",
                "dashboardId",
            ),
            _ => (PrivateResourceKind::Form, "FormPrivateUser", "formId"),
        };
        let invited = PrivateUserRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            resource_id: resource.to_string(),
            project_id: resource.to_string(),
            email: "invited@example.com".to_string(),
            password_hash: String::new(),
            password_salt: None,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        };
        app.store.upsert_private_user(invited.clone()).await?;
        for email in ["ada@example.com", "Invited@example.com"] {
            let sign_in = || async {
                let response = STANDARD.encode(idp.response(&place.sp, email)?);
                app.post_form(&place.acs, &[("SAMLResponse", &response)])
                    .await
            };
            let (one, two, three, four) = tokio::join!(sign_in(), sign_in(), sign_in(), sign_in());
            for answer in [one, two, three, four] {
                let (status, _, body) = answer?;
                let body = String::from_utf8_lossy(&body);
                assert_eq!(status, StatusCode::FOUND, "{}: {body}", place.acs);
            }
        }
        let reader = |email| app.store.find_private_user_by_email(kind, resource, email);
        assert!(reader("ada@example.com").await?.is_some());
        let still = reader("invited@example.com").await?.ok_or("no reader")?;
        assert_eq!(still.id, invited.id);
        if let Some(store) = app.store.postgres() {
            let sql = format!(
                r#"SELECT "email", "isSsoUser" FROM "{table}" WHERE "{owner}" = $1::uuid
                   ORDER BY "email""#
            );
            let readers: Vec<(String, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(resource)
                .fetch_all(store.pool())
                .await?;
            let expected = [("ada@example.com", true), ("invited@example.com", false)];
            let readers: Vec<_> = readers.iter().map(|(e, sso)| (e.as_str(), *sso)).collect();
            assert_eq!(readers, expected, "{table}");
        }
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_pages_reader_is_added_once_as_single_sign_ons,
    a_name_too_long_for_an_account_is_cut_and_signs_its_owner_in,
    first_sign_ins_at_the_same_moment_all_let_their_person_in,
);
