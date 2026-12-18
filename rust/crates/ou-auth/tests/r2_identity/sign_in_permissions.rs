//! A sign-in builds its person's permissions again, for every server, before
//! it makes their session, as Node's do (`AccessTokenService
//! .refreshUserAllPermissions`): once the person is proved, and once a single
//! sign-on has added them to its project's teams. One whose permissions cannot
//! be built fails, as Node's does, and makes no session.

use crate::common::{saml_provider, user, App, Idp, TestResult, HOST, PROJECT};
use axum::http::{header, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::router::IdentityStore;
use ou_auth::saml::{GlobalSsoAttachment, SamlServiceProvider};
use ou_auth::store::InvitationRecord;
use ou_auth::HttpProtocol;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use uuid::Uuid;

/// What Node answers an error it does not explain (`sendUnexplainedError`).
const UNEXPLAINED: &str =
    "The server ran into a problem it could not explain, so this did not finish. Try again in a moment.";
/// A second project, which the server's provider is attached to.
const ATTACHED: &str = "8b4c0d2e-1f3a-4b5c-9d6e-7f8091a2b3c4";
const ATTACHED_TEAM: &str = "9c5d1e3f-2a4b-4c6d-8e7f-8091a2b3c4d5";

fn password() -> String {
    ["Sign", "In", "Permissions", "7"].join("-")
}

fn credentials(password: &str) -> Value {
    json!({ "data": { "email": "ada@example.com", "password": password } })
}

/// A password builds the permissions of whoever it signs in; a wrong one
/// builds none.
async fn a_password_sign_in_builds_its_persons_permissions_once_proved() -> TestResult {
    let app = App::new()?;
    let ada = app
        .store
        .upsert_user(user("ada@example.com", &password())?)
        .await?;
    let wrong = credentials("Not-Her-Password-1");
    let (status, _, _) = app.post("/api/identity/login", wrong).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(app.refreshed.users(), Vec::<String>::new());

    let (status, _, answer) = app
        .post("/api/identity/login", credentials(&password()))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.refreshed.users(), [ada.id]);
    Ok(())
}

/// A project's single sign-on builds its person's permissions once it has
/// added them to the project's teams (`SSO.ts`), and the server's once it
/// has added them to the projects it is attached to (`GlobalSSO.ts`).
async fn a_single_sign_on_builds_its_persons_permissions_once_they_joined() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store
        .seed_project(ATTACHED, vec![ATTACHED_TEAM.to_string()], Some(10));
    let global = Uuid::new_v4().to_string();
    let mut global_provider = saml_provider(&global, &idp, &[]);
    global_provider.owner_id = None;
    global_provider.global_attachments = vec![GlobalSsoAttachment {
        project_id: ATTACHED.to_string(),
        is_enabled: true,
        valid_team_ids: vec![ATTACHED_TEAM.to_string()],
    }];
    app.store.seed_saml_provider(global_provider);
    let ada = app
        .store
        .upsert_user(user("ada@example.com", &password())?)
        .await?;

    let (status, _, _) = app.saml_sign_in(&idp, "ada@example.com").await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(app.refreshed.users(), vec![ada.id.clone()]);
    assert_eq!(app.refreshed.projects(), [vec![PROJECT]]);

    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global);
    let response = STANDARD.encode(idp.response(&sp, "ada@example.com")?);
    let acs = format!("/api/identity/global-idp-login/{global}");
    let (status, _, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(app.refreshed.users(), [ada.id.clone(), ada.id]);
    assert_eq!(
        app.refreshed.projects(),
        [vec![PROJECT], vec![PROJECT, ATTACHED]]
    );
    Ok(())
}

/// A sign-in whose permissions cannot be built fails, as Node's does: with
/// Node's answer for an error it does not explain, no cookie and no session.
async fn a_sign_in_whose_permissions_cannot_be_built_makes_no_session() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let ada = app
        .store
        .upsert_user(user("ada@example.com", &password())?)
        .await?;
    app.refreshed.fails.store(true, Ordering::SeqCst);

    let (status, headers, answer) = app
        .post("/api/identity/login", credentials(&password()))
        .await?;
    let unexplained = json!({ "message": UNEXPLAINED });
    assert_eq!(
        (status, answer),
        (StatusCode::INTERNAL_SERVER_ERROR, unexplained.clone())
    );
    assert!(headers.get(header::SET_COOKIE).is_none());

    let (status, headers, body) = app.saml_sign_in(&idp, "ada@example.com").await?;
    let answer: Value = serde_json::from_slice(&body)?;
    assert_eq!(
        (status, answer),
        (StatusCode::INTERNAL_SERVER_ERROR, unexplained)
    );
    assert!(headers.get(header::SET_COOKIE).is_none());
    assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());
    Ok(())
}

/// The server's provider adds somebody to the teams of the projects it is attached to only when
/// they are in none of them yet (`GlobalSsoProvisioning.addToAttachedProjects`): whoever is in
/// the project already, or invited to it, keeps what they have there, at every sign-in.
async fn a_server_wide_sign_in_leaves_whom_a_project_has_as_they_are() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let kept_team = Uuid::new_v4().to_string();
    app.store.seed_project(
        ATTACHED,
        vec![ATTACHED_TEAM.to_string(), kept_team.clone()],
        Some(10),
    );
    let global = Uuid::new_v4().to_string();
    let mut global_provider = saml_provider(&global, &idp, &[]);
    global_provider.owner_id = None;
    global_provider.global_attachments = vec![GlobalSsoAttachment {
        project_id: ATTACHED.to_string(),
        is_enabled: true,
        valid_team_ids: vec![ATTACHED_TEAM.to_string()],
    }];
    app.store.seed_saml_provider(global_provider);
    let invited = app
        .store
        .upsert_user(user("bo@example.com", &password())?)
        .await?;
    app.store.seed_invitation(InvitationRecord {
        token: Uuid::new_v4().to_string(),
        project_id: ATTACHED.to_string(),
        team_id: kept_team,
        email: "bo@example.com".to_string(),
        accepted: false,
    });
    let newcomer = app
        .store
        .upsert_user(user("cy@example.com", &password())?)
        .await?;

    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global);
    let acs = format!("/api/identity/global-idp-login/{global}");
    // Bo, only invited, is in no project yet and is told so: the sign-in accepts no invitation.
    let response = STANDARD.encode(idp.response(&sp, "bo@example.com")?);
    let (status, _, page) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::OK);
    let page = String::from_utf8(page)?;
    assert!(page.contains("No project access."), "{page}");
    let response = STANDARD.encode(idp.response(&sp, "cy@example.com")?);
    let (status, _, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    // Bo's invitation waits for Bo; Cy, in no team of the project, joins the provider's.
    assert!(!app
        .store
        .user_projects(&invited.id)
        .await?
        .contains(ATTACHED));
    assert!(app
        .store
        .user_projects(&newcomer.id)
        .await?
        .contains(ATTACHED));
    Ok(())
}

/// The server's provider, attached to [`ATTACHED`] with its [`ATTACHED_TEAM`], and the address
/// its sign-ins are answered at.
fn attached_global_provider(app: &App, idp: &Idp) -> (SamlServiceProvider, String) {
    app.store
        .seed_project(ATTACHED, vec![ATTACHED_TEAM.to_string()], Some(10));
    let global = Uuid::new_v4().to_string();
    let mut global_provider = saml_provider(&global, idp, &[]);
    global_provider.owner_id = None;
    global_provider.global_attachments = vec![GlobalSsoAttachment {
        project_id: ATTACHED.to_string(),
        is_enabled: true,
        valid_team_ids: vec![ATTACHED_TEAM.to_string()],
    }];
    app.store.seed_saml_provider(global_provider);
    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global);
    (sp, format!("/api/identity/global-idp-login/{global}"))
}

/// A sign-in through the server's provider is a single sign-on, as a project's is (Node's
/// `GlobalSSO` signs in with `isGlobalLogin: false`): the session lengths of single sign-on
/// apply to it, and ending the sessions made without one leaves it. A password's is not.
async fn a_server_wide_sign_in_is_kept_as_a_single_sign_on() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let (sp, acs) = attached_global_provider(&app, &idp);
    let ada = app
        .store
        .upsert_user(user("ada@example.com", &password())?)
        .await?;

    let response = STANDARD.encode(idp.response(&sp, "ada@example.com")?);
    let (status, _, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    let (status, _, answer) = app
        .post("/api/identity/login", credentials(&password()))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let sessions = app.store.list_user_sessions(&ada.id).await?;
    let mut without_sso: Vec<bool> = sessions.iter().map(|s| s.is_global_login).collect();
    without_sso.sort_unstable();
    // The provider's session is a single sign-on's; the password's is not.
    assert_eq!(without_sso, [false, true]);
    Ok(())
}

/// The server's provider signs in no account whose address was never proved (Node's
/// `GlobalSSO`/`GlobalOIDC`): the account is sent the link that proves it again, joins no
/// project and gets no session.
async fn a_server_wide_sign_in_waits_for_the_address_to_be_proved() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let (sp, acs) = attached_global_provider(&app, &idp);
    let mut unproved = user("ada@example.com", &password())?;
    unproved.is_email_verified = false;
    let ada = app.store.upsert_user(unproved).await?;

    let response = STANDARD.encode(idp.response(&sp, "ada@example.com")?);
    let (status, _, page) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::OK);
    let page = String::from_utf8(page)?;
    assert!(page.contains("Email not verified."), "{page}");
    assert!(
        page.contains("We have sent you an email with the verification link."),
        "{page}"
    );
    assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());
    assert!(!app.store.user_projects(&ada.id).await?.contains(ATTACHED));
    assert_eq!(app.refreshed.users(), Vec::<String>::new());
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].to, "ada@example.com");
    let link = sent[0].link.as_deref().unwrap_or_default();
    assert!(link.contains("/accounts/verify-email/"), "{link}");
    Ok(())
}

ou_auth::twin_tests!(
    a_password_sign_in_builds_its_persons_permissions_once_proved,
    a_single_sign_on_builds_its_persons_permissions_once_they_joined,
    a_sign_in_whose_permissions_cannot_be_built_makes_no_session,
    a_server_wide_sign_in_leaves_whom_a_project_has_as_they_are,
    a_server_wide_sign_in_is_kept_as_a_single_sign_on,
    a_server_wide_sign_in_waits_for_the_address_to_be_proved,
);
