//! A sign-in builds its person's permissions again, for every server, before
//! it makes their session, as Node's do (`AccessTokenService
//! .refreshUserAllPermissions`): once the person is proved, and once a single
//! sign-on has added them to its project's teams. One whose permissions cannot
//! be built fails, as Node's does, and makes no session.

use crate::common::{
    query_value, saml_provider, sends_email, user, App, Idp, TestResult, HOST, PROJECT, PROVIDER,
    TEAM,
};
use axum::http::{header, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::router::{IdentityStore, SamlProviderConfig};
use ou_auth::saml::{GlobalSsoAttachment, SamlServiceProvider};
use ou_auth::store::InvitationRecord;
use ou_auth::HttpProtocol;
use ou_testkit::CapturedLog;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use uuid::Uuid;

/// What Node answers an error it does not explain (`sendUnexplainedError`).
const UNEXPLAINED: &str =
    "The server ran into a problem it could not explain, so this did not finish. Try again in a moment.";
/// A second project, which the server's provider is attached to.
pub const ATTACHED: &str = "8b4c0d2e-1f3a-4b5c-9d6e-7f8091a2b3c4";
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
    // Both sign in: Bo's invitation counts as a membership, as Node counted it, and Bo accepts
    // it in the Dashboard; the sign-in accepts nothing for him.
    for email in ["bo@example.com", "cy@example.com"] {
        let response = STANDARD.encode(idp.response(&sp, email)?);
        let (status, _, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
        assert_eq!(status, StatusCode::FOUND, "{email}");
    }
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

/// What the log says of `email`'s sign-in through a provider of the server's own: the lines about
/// it, and the page's status.
async fn lines_of_a_server_wide_sign_in(
    app: &App,
    idp: &Idp,
    provider: SamlProviderConfig,
    email: &str,
) -> Result<(StatusCode, Vec<String>), Box<dyn std::error::Error>> {
    let id = provider.id.clone();
    app.store.seed_saml_provider(provider);
    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &id);
    let response = STANDARD.encode(idp.response(&sp, email)?);
    let acs = format!("/api/identity/global-idp-login/{id}");
    let log = CapturedLog::default();
    let listening = log.listen();
    let (status, _, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    drop(listening);
    let mut lines = log.lines();
    lines.retain(|line| line.contains("The server's SAML provider"));
    Ok((status, lines))
}

/// Somebody without an account whom the server's provider turns away reads only that they need to
/// be invited: the log says which provider it was and why, and not who.
async fn the_log_says_why_the_servers_provider_turned_somebody_away() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.store
        .seed_project(ATTACHED, vec![ATTACHED_TEAM.to_string()], Some(10));
    let attached = |teams: &[&str]| GlobalSsoAttachment {
        project_id: ATTACHED.to_string(),
        is_enabled: true,
        valid_team_ids: teams.iter().map(ToString::to_string).collect(),
    };
    for (is_invited_first, attachments, why) in [
        (
            true,
            vec![attached(&[ATTACHED_TEAM])],
            "\"People without an account\" is \"Must be invited first\"",
        ),
        (false, Vec::new(), "no project is attached to it"),
        (
            false,
            vec![attached(&[])],
            "none of its attached projects has teams of that project",
        ),
    ] {
        let id = Uuid::new_v4().to_string();
        let mut provider = saml_provider(&id, &idp, &[]);
        provider.owner_id = None;
        provider.disable_sign_up_with_sso = is_invited_first;
        provider.global_attachments = attachments;
        let named = format!("The server's SAML provider \"{}\" ({id})", provider.name);
        let (status, lines) =
            lines_of_a_server_wide_sign_in(&app, &idp, provider, "newcomer@example.com").await?;
        assert_eq!(status, StatusCode::OK);
        let [line] = lines.as_slice() else {
            return Err(format!("{why}: {lines:?}").into());
        };
        assert!(line.contains(&named) && line.contains(why), "{line}");
        assert!(!line.contains("newcomer"), "{line}");
    }
    Ok(())
}

/// Somebody whom an attached project has no room for signs in, and is not in the project: the log
/// says so.
async fn the_log_says_that_an_attached_project_has_no_room() -> TestResult {
    // Only a server that bills its projects holds them to how many people they have room for.
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.store
        .seed_project(ATTACHED, vec![ATTACHED_TEAM.to_string()], Some(1));
    for (email, is_added) in [("ada@example.com", true), ("bo@example.com", false)] {
        let person = app.store.upsert_user(user(email, &password())?).await?;
        let mut provider = saml_provider(&Uuid::new_v4().to_string(), &idp, &[]);
        provider.owner_id = None;
        provider.global_attachments = vec![GlobalSsoAttachment {
            project_id: ATTACHED.to_string(),
            is_enabled: true,
            valid_team_ids: vec![ATTACHED_TEAM.to_string()],
        }];
        let (_, lines) = lines_of_a_server_wide_sign_in(&app, &idp, provider, email).await?;
        let projects = app.store.user_projects(&person.id).await?;
        assert_eq!(projects.contains(ATTACHED), is_added, "{email}");
        let no_room = format!(
            "did not add user {} to project {ATTACHED}: it has no room for another person.",
            person.id
        );
        assert_eq!(
            lines.iter().any(|line| line.contains(&no_room)),
            !is_added,
            "{email}: {lines:?}"
        );
    }
    Ok(())
}

/// The server's provider, attached to [`ATTACHED`] with its [`ATTACHED_TEAM`], and the address
/// its sign-ins are answered at.
pub fn attached_global_provider(app: &App, idp: &Idp) -> (SamlServiceProvider, String) {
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

/// The server's provider vouches for the address of an account that waits to have it confirmed:
/// its person is signed in at once, and in the projects the provider is attached to.
async fn a_server_wide_sign_in_proves_the_address() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let idp = Idp::new()?;
    let (sp, acs) = attached_global_provider(&app, &idp);
    let mut unproved = user("ada@example.com", &password())?;
    unproved.is_email_verified = false;
    let ada = app.store.upsert_user(unproved).await?;

    let response = STANDARD.encode(idp.response(&sp, "ada@example.com")?);
    let (status, _, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 1);
    assert!(app.store.user_projects(&ada.id).await?.contains(ATTACHED));
    assert_eq!(app.refreshed.users(), [ada.id]);
    assert!(app.account("ada@example.com").await?.is_email_verified);
    Ok(())
}

/// A project whose plan has no room for one more person keeps a newcomer out, on a server that
/// bills its projects. Its own provider tells them so and signs them in to nothing; the server's
/// signs them in to the other projects it is attached to.
async fn a_full_project_takes_nobody_who_signs_in() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 1);
    let mut accounts = Vec::new();
    for email in ["ada@example.com", "bo@example.com", "cy@example.com"] {
        let account = app.store.upsert_user(user(email, &password())?).await?;
        app.store
            .grant_project_sso_consent(PROJECT, &account.id)
            .await?;
        accounts.push(account);
    }
    let [ada, bo, cy] = accounts.as_slice() else {
        return Err("three accounts".into());
    };
    app.store
        .add_user_to_project_teams(PROJECT, &ada.id, &[TEAM.to_string()])
        .await?;

    let (status, _, _) = app.saml_sign_in(&idp, &ada.email).await?;
    assert_eq!(status, StatusCode::FOUND);
    // Bo is not an active member of PROJECT: even with a stale consent row, Bo cannot
    // sign in directly and confirming via mailbox hits the seat limit.
    let (status, headers, _) = app.saml_sign_in(&idp, &bo.email).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::SET_COOKIE).is_none());
    assert!(app.store.list_user_sessions(&bo.id).await?.is_empty());
    let link = app
        .extended_outbox()
        .await?
        .into_iter()
        .find(|mail| mail.to == bo.email)
        .and_then(|mail| mail.link)
        .ok_or("confirmation link for bo")?;
    let token = query_value(&link, "token")?;
    let signature = query_value(&link, "signature")?;
    let (status, _, confirm_bytes) = app
        .post_form(
            &format!("/api/identity/sso-sign-in-confirmation/saml/{PROJECT}/{PROVIDER}"),
            &[("token", token.as_str()), ("signature", signature.as_str())],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let confirm_html = String::from_utf8(confirm_bytes)?;
    assert!(
        confirm_html.contains("No room in this project.")
            && confirm_html.contains("Ask a Project Owner"),
        "{confirm_html}"
    );
    assert!(app.store.user_projects(&bo.id).await?.is_empty());

    app.store
        .seed_project(ATTACHED, vec![ATTACHED_TEAM.to_string()], None);
    let global = Uuid::new_v4().to_string();
    let mut provider = saml_provider(&global, &idp, &[]);
    provider.owner_id = None;
    provider.global_attachments = [(PROJECT, TEAM), (ATTACHED, ATTACHED_TEAM)]
        .map(|(project, team)| GlobalSsoAttachment {
            project_id: project.to_string(),
            is_enabled: true,
            valid_team_ids: vec![team.to_string()],
        })
        .to_vec();
    app.store.seed_saml_provider(provider);
    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global);
    let response = STANDARD.encode(idp.response(&sp, &cy.email)?);
    let acs = format!("/api/identity/global-idp-login/{global}");
    let (status, _, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    let projects = app.store.user_projects(&cy.id).await?;
    assert!(projects.contains(ATTACHED) && !projects.contains(PROJECT));
    Ok(())
}

ou_auth::twin_tests!(
    a_password_sign_in_builds_its_persons_permissions_once_proved,
    a_single_sign_on_builds_its_persons_permissions_once_they_joined,
    a_sign_in_whose_permissions_cannot_be_built_makes_no_session,
    a_server_wide_sign_in_leaves_whom_a_project_has_as_they_are,
    the_log_says_why_the_servers_provider_turned_somebody_away,
    the_log_says_that_an_attached_project_has_no_room,
    a_full_project_takes_nobody_who_signs_in,
    a_server_wide_sign_in_is_kept_as_a_single_sign_on,
    a_server_wide_sign_in_proves_the_address,
);
