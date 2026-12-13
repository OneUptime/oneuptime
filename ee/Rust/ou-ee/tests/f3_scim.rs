//! SCIM 2.0 routes, OAuth client credentials and the dashboard's client-secret
//! routes (`ou_ee::scim`), held to what `ee/Server/Identity` does in Node.

#[path = "support/identity.rs"]
mod identity;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_auth::crypto_tokens::{JsonWebToken, TokenSigningKey};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::scim::{
    build_scim_api_router, build_scim_identity_router, evaluate_below_plan_scim, parse_scim_filter,
    read_scim_access_token, scim_client_secret_fingerprint, sign_scim_access_token,
    BelowPlanDecision, ScimAccessTokenClaims, ScimApiState, ScimConnectionConfig,
    ScimConnectionType,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The installation's token signing key: an operator's `ENCRYPTION_SECRET`.
fn signing_key() -> TokenSigningKey {
    TokenSigningKey::from_encryption_secret(Some("f3-scim-signing-key"))
}

/// A trial license: every Enterprise feature is active.
fn trial_license() -> Arc<LicenseProvider> {
    license_first_seen(Utc::now())
}

/// A trial that ended weeks ago: no Enterprise feature is active.
fn lapsed_license() -> Arc<LicenseProvider> {
    license_first_seen(Utc::now() - ChronoDuration::days(30))
}

fn license_first_seen(first_seen: chrono::DateTime<Utc>) -> Arc<LicenseProvider> {
    Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(first_seen),
            ..Default::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ))
}

/// A connection of `project`, with a bearer token and an OAuth client secret
/// that works for another month. Its client ID is its id, as in Node.
fn connection(project: &str, bearer: &str, secret: &str) -> ScimConnectionConfig {
    ScimConnectionConfig {
        id: Uuid::new_v4(),
        scope_id: project.to_string(),
        below_plan: false,
        bearer_token_hash: Some(ScimConnectionConfig::hash_secret(bearer)),
        oauth_client_secret_hash: Some(ScimConnectionConfig::hash_secret(secret)),
        oauth_client_secret_expires_at: Some(Utc::now() + ChronoDuration::days(30)),
        oauth_previous_client_secret_hash: None,
        oauth_previous_client_secret_expires_at: None,
    }
}

fn state_with(
    license: Arc<LicenseProvider>,
    projects: Vec<ScimConnectionConfig>,
    status_pages: Vec<ScimConnectionConfig>,
) -> Arc<ScimApiState> {
    Arc::new(ScimApiState {
        license,
        token_signing_key: signing_key(),
        project_connections: RwLock::new(projects.into_iter().map(|c| (c.id, c)).collect()),
        status_page_connections: RwLock::new(status_pages.into_iter().map(|c| (c.id, c)).collect()),
        users: RwLock::new(HashMap::new()),
        groups: RwLock::new(HashMap::new()),
    })
}

/// Sends `request`, answering its status, headers and JSON body (`Null` when empty).
async fn send(
    router: &Router,
    request: Request<Body>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, headers, body))
}

fn secret_route(kind: &str, id: &str, previous: bool) -> String {
    let suffix = if previous { "/previous" } else { "" };
    format!("/{kind}/{id}/oauth-client-secret{suffix}")
}

fn rotate(kind: &str, id: &str, headers: &[(&str, &str)]) -> Result<Request<Body>, http::Error> {
    secret_request(Method::POST, secret_route(kind, id, false), headers)
}

fn revoke(kind: &str, id: &str, headers: &[(&str, &str)]) -> Result<Request<Body>, http::Error> {
    secret_request(Method::DELETE, secret_route(kind, id, true), headers)
}

fn secret_request(
    method: Method,
    uri: String,
    headers: &[(&str, &str)],
) -> Result<Request<Body>, http::Error> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::empty())
}

fn token_request(authorization: Option<&str>, form: &str) -> Result<Request<Body>, http::Error> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/scim/oauth/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(value) = authorization {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder.body(Body::from(form.to_string()))
}

fn basic(client_id: &str, secret: &str) -> String {
    format!(
        "Basic {}",
        BASE64_STD.encode(format!("{client_id}:{secret}"))
    )
}

/// `CommonAPI`'s refusal of a caller who does not belong to the project, or of a
/// connection that is not that project's.
const NOT_YOUR_PROJECTS_DATA: &str = "You are not authorized to access this project's data.";

/// Node (`SCIMOAuthClientSecret.ts`, `getAuthorizedConnection`): the caller acts
/// for a project, and only that project's connections' secrets can be made or
/// deleted. Another project's connection, a missing one and a malformed id are
/// refused alike, so the routes tell nobody which ids exist.
#[tokio::test]
async fn client_secrets_change_only_for_the_callers_own_project() -> TestResult {
    let ids = Identities::new();
    let (project_a, project_b) = (ids.project(), ids.project());
    let ours = connection(project_a, "bearer-a", "secret-a");
    let theirs = connection(project_b, "bearer-b", "secret-b");
    let our_page = connection(project_a, "bearer-pa", "secret-pa");
    let their_page = connection(project_b, "bearer-pb", "secret-pb");
    let (ours_id, theirs_id) = (ours.id.to_string(), theirs.id.to_string());
    let (our_page_id, their_page_id) = (our_page.id.to_string(), their_page.id.to_string());
    let state = state_with(
        trial_license(),
        vec![ours, theirs.clone()],
        vec![our_page, their_page.clone()],
    );
    let api = build_scim_api_router(Arc::clone(&state), ids.auth());
    let identity = build_scim_identity_router(Arc::clone(&state));
    let owner = ids.member(project_a, &["ProjectOwner"])?;
    let admin_id = Uuid::new_v4().to_string();
    ids.grant(&admin_id, project_a, &[])?;
    let master_admin = ids.session_of(&admin_id, true)?;

    let refused = json!({ "error": NOT_YOUR_PROJECTS_DATA });
    for (kind, foreign) in [
        ("project-scim", theirs_id.as_str()),
        ("status-page-scim", their_page_id.as_str()),
    ] {
        let missing = Uuid::new_v4().to_string();
        let simple = Uuid::new_v4().simple().to_string();
        for id in [foreign, missing.as_str(), "not-a-uuid", simple.as_str()] {
            for request in [
                rotate(kind, id, &[owner, tenant(project_a)])?,
                revoke(kind, id, &[owner, tenant(project_a)])?,
                // A master admin acting for project A is still held to project A.
                rotate(kind, id, &[master_admin, tenant(project_a)])?,
            ] {
                let (status, _, body) = send(&api, request).await?;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind} {id}");
                assert_eq!(body, refused, "{kind} {id}");
            }
        }
    }

    // Without a project, nothing is read at all - not even for a master admin.
    let no_project = json!({ "error": "Project ID is required" });
    for request in [
        rotate("project-scim", &ours_id, &[master_admin])?,
        revoke("project-scim", &ours_id, &[master_admin])?,
        rotate(
            "status-page-scim",
            &our_page_id,
            &[owner, ("tenantid", "  ")],
        )?,
        revoke("status-page-scim", &our_page_id, &[owner])?,
    ] {
        let (status, _, body) = send(&api, request).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body, no_project);
    }

    // Project B's secrets were never touched: its own secret still gets a token.
    let (status, _, _) = send(
        &identity,
        token_request(
            Some(&basic(&theirs_id, "secret-b")),
            "grant_type=client_credentials",
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let stored = state
        .project_connections
        .read()
        .get(&theirs.id)
        .map(|c| c.oauth_client_secret_hash.clone());
    assert_eq!(stored, Some(theirs.oauth_client_secret_hash.clone()));
    let stored_page = state
        .status_page_connections
        .read()
        .get(&their_page.id)
        .map(|c| c.oauth_client_secret_hash.clone());
    assert_eq!(
        stored_page,
        Some(their_page.oauth_client_secret_hash.clone())
    );

    // The caller's own connection: a new secret, answered once, that works.
    let (status, headers, body) = send(
        &api,
        rotate("project-scim", &ours_id, &[owner, tenant(project_a)])?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(body["hasPreviousSecret"], json!(true));
    let new_secret = body["clientSecret"].as_str().ok_or("clientSecret")?;
    let (status, _, _) = send(
        &identity,
        token_request(
            Some(&basic(&ours_id, new_secret)),
            "grant_type=client_credentials",
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = send(
        &api,
        revoke(
            "status-page-scim",
            &our_page_id,
            &[owner, tenant(project_a)],
        )?,
    )
    .await?;
    assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
    Ok(())
}

/// Node's routes authenticate their caller (`getUserMiddleware`,
/// `assertAuthenticatedProjectPrincipal`) and write through the connection's
/// service with the caller's permissions: nobody, whatever headers they write,
/// changes a secret, and a member changes one only with the permission a save of
/// the connection takes.
#[tokio::test]
async fn client_secrets_change_only_for_whoever_may_save_the_connection() -> TestResult {
    let ids = Identities::new();
    let project = ids.project();
    let conn = connection(project, "bearer-a", "secret-a");
    let page = connection(project, "bearer-p", "secret-p");
    let (conn_id, page_id) = (conn.id.to_string(), page.id.to_string());
    let state = state_with(trial_license(), vec![conn.clone()], vec![page.clone()]);
    let api = build_scim_api_router(Arc::clone(&state), ids.auth());
    let forged: [Header; 4] = [
        ("x-master-admin", "true"),
        ("x-user-id", "a-user"),
        ("x-project-permissions", "ProjectOwner"),
        ("projectid", project),
    ];
    let viewer = ids.member(project, &["Viewer"])?;
    let admin = ids.member(project, &["ProjectAdmin"])?;
    let sso_editor = ids.member(project, &["EditStatusPageSSO"])?;
    let outsider = ids.user()?;
    let not_allowed =
        |table: &str| json!({ "error": format!("You do not have permission to update {table}.") });
    for (kind, id, headers, status, body) in [
        // Nobody, whatever they write.
        (
            "project-scim",
            conn_id.as_str(),
            &[tenant(project)][..],
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Authentication required. Please sign in to access this resource." }),
        ),
        (
            "status-page-scim",
            page_id.as_str(),
            &forged[..],
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Authentication required. Please sign in to access this resource." }),
        ),
        (
            "project-scim",
            conn_id.as_str(),
            &[
                ("authorization", "Bearer no-longer-a-session"),
                tenant(project),
            ],
            StatusCode::UNAUTHORIZED,
            json!({ "message": "AccessToken is invalid or expired. Please refresh your token." }),
        ),
        // Someone who is no member of the project.
        (
            "project-scim",
            conn_id.as_str(),
            &[outsider, tenant(project)],
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": NOT_YOUR_PROJECTS_DATA }),
        ),
        // Members without the permission a save takes.
        (
            "project-scim",
            conn_id.as_str(),
            &[viewer, tenant(project)],
            StatusCode::UNPROCESSABLE_ENTITY,
            not_allowed("SCIM"),
        ),
        (
            "project-scim",
            conn_id.as_str(),
            &[admin, tenant(project)],
            StatusCode::UNPROCESSABLE_ENTITY,
            not_allowed("SCIM"),
        ),
        (
            "status-page-scim",
            page_id.as_str(),
            &[viewer, tenant(project)],
            StatusCode::UNPROCESSABLE_ENTITY,
            not_allowed("Status Page SCIM"),
        ),
        (
            "status-page-scim",
            page_id.as_str(),
            &[sso_editor, tenant(project)],
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": "You must have permission to read Status Page SCIM in order to update it." }),
        ),
    ] {
        for request in [rotate(kind, id, headers)?, revoke(kind, id, headers)?] {
            let (got, _, answer) = send(&api, request).await?;
            assert_eq!((got, &answer), (status, &body), "{kind} {headers:?}");
        }
    }
    // Nothing was changed.
    assert_eq!(
        state
            .project_connections
            .read()
            .get(&conn.id)
            .map(|c| c.oauth_client_secret_hash.clone()),
        Some(conn.oauth_client_secret_hash.clone())
    );
    assert_eq!(
        state
            .status_page_connections
            .read()
            .get(&page.id)
            .map(|c| c.oauth_client_secret_hash.clone()),
        Some(page.oauth_client_secret_hash.clone())
    );

    // A project admin edits a status page's single sign-on; the project's own API
    // key acts with the permissions it holds; a master admin who belongs to the
    // project is spared the permission check.
    let key = ids.project_api_key(project, &["ProjectOwner"])?;
    let admin_id = Uuid::new_v4().to_string();
    ids.grant(&admin_id, project, &[])?;
    let master_admin = ids.session_of(&admin_id, true)?;
    for (kind, id, caller) in [
        ("status-page-scim", page_id.as_str(), admin),
        ("project-scim", conn_id.as_str(), key),
        ("project-scim", conn_id.as_str(), master_admin),
    ] {
        let (status, _, body) = send(&api, rotate(kind, id, &[caller, tenant(project)])?).await?;
        assert_eq!(status, StatusCode::OK, "{kind} {caller:?}");
        assert!(body["clientSecret"].is_string());
        let (status, _, _) = send(&api, revoke(kind, id, &[caller, tenant(project)])?).await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{kind} {caller:?}");
    }

    // Outside the Enterprise Edition no connection is saved, so no secret is made.
    ids.resolver().set_enterprise_edition(false);
    let owner = ids.member(project, &["ProjectOwner"])?;
    let (status, _, body) = send(
        &api,
        rotate("project-scim", &conn_id, &[owner, tenant(project)])?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::PAYMENT_REQUIRED,
            json!({ "error": "SCIM requires an active OneUptime Enterprise Edition license to update." })
        )
    );
    Ok(())
}

/// Node's `LicensedFeatureGate.SCIM_UNAVAILABLE_MESSAGE`.
const SCIM_UNAVAILABLE: &str = "SCIM provisioning is unavailable because this OneUptime installation's Enterprise license has lapsed or does not include it. Nothing was changed. Provisioning resumes as soon as a OneUptime administrator renews the license.";

/// Node (`LicensedFeatureGate.forScim`) refuses every SCIM route of a lapsed
/// license with 403 and says why, before the bearer token or the id is read.
#[tokio::test]
async fn a_lapsed_license_refuses_scim_saying_why() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let id = conn.id;
    let state = state_with(lapsed_license(), vec![conn.clone()], vec![conn]);
    let identity = build_scim_identity_router(state);
    for uri in [
        format!("/scim/v2/{id}/Users"),
        "/scim/v2/not-a-uuid/Groups".to_string(),
        format!("/status-page-scim/v2/{id}/Users"),
    ] {
        let request = Request::builder()
            .uri(&uri)
            .header(header::AUTHORIZATION, "Bearer bearer-a")
            .body(Body::empty())?;
        let (status, headers, body) = send(&identity, request).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/scim+json")
        );
        assert_eq!(
            body,
            json!({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "status": "403",
                "detail": SCIM_UNAVAILABLE,
            })
        );
    }
    Ok(())
}

/// Node mounts `LicensedFeatureGate.forScim` on the token route too: a lapsed
/// license issues no access token, whatever the credentials.
#[tokio::test]
async fn a_lapsed_license_issues_no_access_token() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let client_id = conn.id.to_string();
    let identity = build_scim_identity_router(state_with(lapsed_license(), vec![conn], vec![]));
    for request in [
        token_request(
            Some(&basic(&client_id, "secret-a")),
            "grant_type=client_credentials",
        )?,
        token_request(
            None,
            &format!("grant_type=client_credentials&client_id={client_id}&client_secret=secret-a"),
        )?,
        token_request(None, "")?,
    ] {
        let (status, _, body) = send(&identity, request).await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["detail"], json!(SCIM_UNAVAILABLE));
        assert!(body.get("access_token").is_none());
    }
    Ok(())
}

fn scim_get(uri: &str, bearer: &str) -> Result<Request<Body>, http::Error> {
    Request::builder()
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .body(Body::empty())
}

fn scim_send(
    method: Method,
    uri: &str,
    bearer: &str,
    body: &Value,
) -> Result<Request<Body>, http::Error> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/scim+json")
        .body(Body::from(body.to_string()))
}

fn user_names(list: &Value) -> Vec<String> {
    let mut names: Vec<String> = list["Resources"]
        .as_array()
        .map(|users| {
            users
                .iter()
                .filter_map(|u| u["userName"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn encode_query(filter: &str) -> String {
    url::form_urlencoded::byte_serialize(filter.as_bytes()).collect()
}

/// Node (`listProjectScimUsers`, `getStatusPageUserNameFilter`): a project's
/// users are filtered by userName, externalId and id, a status page's by one
/// userName equality. Any other filter is an invalid filter, never "every
/// user": an identity provider looking up a user it has not created yet must
/// get none, or it would update somebody else.
#[tokio::test]
async fn user_lists_answer_only_the_filters_oneuptime_keeps() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let page = connection("project-a", "bearer-a", "secret-pa");
    let (id, page_id) = (conn.id, page.id);
    let state = state_with(trial_license(), vec![conn], vec![page]);
    let identity = build_scim_identity_router(state);
    let users = format!("/scim/v2/{id}/Users");
    let page_users = format!("/status-page-scim/v2/{page_id}/Users");
    let mut alice_id = String::new();
    for (uri, name) in [
        (&users, "alice@acme.com"),
        (&users, "bob@acme.com"),
        (&page_users, "alice@acme.com"),
    ] {
        let (status, _, body) = send(
            &identity,
            scim_send(Method::POST, uri, "bearer-a", &json!({ "userName": name }))?,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        if uri == &users && name.starts_with("alice") {
            alice_id = body["id"].as_str().ok_or("id")?.to_string();
        }
    }

    let filtered = |base: &str, filter: &str| format!("{base}?filter={}", encode_query(filter));
    for (filter, expected) in [
        (
            r#"userName eq "ALICE@acme.com""#.to_string(),
            vec!["alice@acme.com"],
        ),
        (
            format!(r#"id eq "{}""#, alice_id.to_uppercase()),
            vec!["alice@acme.com"],
        ),
        (r#"externalId eq "entra-123""#.to_string(), vec![]),
        (
            format!(r#"userName eq "bob@acme.com" and id eq "{alice_id}""#),
            vec![],
        ),
        (r#"userName eq 42"#.to_string(), vec![]),
        (String::new(), vec!["alice@acme.com", "bob@acme.com"]),
    ] {
        let (status, _, body) =
            send(&identity, scim_get(&filtered(&users, &filter), "bearer-a")?).await?;
        assert_eq!(status, StatusCode::OK, "{filter}");
        assert_eq!(user_names(&body), expected, "{filter}");
        assert_eq!(body["totalResults"], json!(expected.len()), "{filter}");
    }

    let invalid = |detail: &str| {
        json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
            "status": "400",
            "scimType": "invalidFilter",
            "detail": detail,
        })
    };
    let project_only = invalid("OneUptime filters users by userName, externalId and id.");
    for filter in [
        r#"displayName eq "Alice""#,
        r#"emails[value eq "alice@acme.com"]"#,
        r#"active eq true"#,
        r#"userName[value eq "alice@acme.com"]"#,
        r#"userName eq "alice@acme.com" and name.givenName eq "Alice""#,
    ] {
        let (status, _, body) =
            send(&identity, scim_get(&filtered(&users, filter), "bearer-a")?).await?;
        assert_eq!(
            (status, body),
            (StatusCode::BAD_REQUEST, project_only.clone()),
            "{filter}"
        );
    }
    // A filter of nothing but spaces is no filter at all: invalid.
    let (status, _, body) =
        send(&identity, scim_get(&filtered(&users, "   "), "bearer-a")?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["scimType"], json!("invalidFilter"));

    let (status, _, body) = send(
        &identity,
        scim_get(
            &filtered(&page_users, r#"userName eq "Alice@Acme.com""#),
            "bearer-a",
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(user_names(&body), vec!["alice@acme.com"]);
    let page_only = invalid(
        r#"A status page's private users are filtered by userName only, as in userName eq "someone@example.com"."#,
    );
    for filter in [
        format!(r#"id eq "{alice_id}""#),
        r#"userName eq "alice@acme.com" and userName eq "alice@acme.com""#.to_string(),
        r#"externalId eq "entra-123""#.to_string(),
    ] {
        let (status, _, body) = send(
            &identity,
            scim_get(&filtered(&page_users, &filter), "bearer-a")?,
        )
        .await?;
        assert_eq!(
            (status, body),
            (StatusCode::BAD_REQUEST, page_only.clone()),
            "{filter}"
        );
    }
    Ok(())
}

/// Node reads what a PUT or PATCH says of `active` with `readScimActive`
/// (`true`/`false`, or those words in any case) under attribute names of any
/// case, with or without the User schema's URN; a PATCH's path-less `replace`
/// of `{"active": false}` (how Microsoft Entra ID deprovisions) deactivates, a
/// PATCH with no `Operations` replaces its attributes, `remove` never
/// deactivates, and a boolean sent for another attribute says nothing of
/// `active`.
#[tokio::test]
async fn user_updates_read_active_as_node_does() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let id = conn.id;
    let state = state_with(trial_license(), vec![conn], vec![]);
    let identity = build_scim_identity_router(Arc::clone(&state));
    let (status, _, created) = send(
        &identity,
        scim_send(
            Method::POST,
            &format!("/scim/v2/{id}/Users"),
            "bearer-a",
            &json!({ "userName": "alice@acme.com", "displayName": "Alice" }),
        )?,
    )
    .await?;
    assert_eq!(
        (status, &created["active"]),
        (StatusCode::CREATED, &json!(true))
    );
    let user = format!(
        "/scim/v2/{id}/Users/{}",
        created["id"].as_str().ok_or("id")?
    );
    let ops = |operations: Value| json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": operations });

    for (method, body, active) in [
        // Entra ID: a path-less Replace of the attributes.
        (
            Method::PATCH,
            ops(json!([{ "op": "Replace", "value": { "active": false } }])),
            false,
        ),
        (
            Method::PATCH,
            ops(json!([{ "op": "replace", "path": "active", "value": " True " }])),
            true,
        ),
        // A boolean for another attribute says nothing of active.
        (
            Method::PATCH,
            ops(
                json!([{ "op": "replace", "path": "emails[type eq \"work\"].primary", "value": false }]),
            ),
            true,
        ),
        (
            Method::PATCH,
            ops(
                json!([{ "op": "replace", "path": "urn:ietf:params:scim:schemas:core:2.0:User:Active", "value": "FALSE" }]),
            ),
            false,
        ),
        // Removing active is not a request to change it.
        (
            Method::PATCH,
            ops(json!([{ "op": "remove", "path": "active", "value": true }])),
            false,
        ),
        // The last operation that says anything wins; an unknown op says nothing.
        (
            Method::PATCH,
            ops(json!([
                { "op": "replace", "path": "active", "value": true },
                { "op": "replace", "path": "active", "value": "maybe" },
                { "op": "copy", "path": "active", "value": false },
            ])),
            true,
        ),
        // A PATCH of attributes with no Operations replaces them.
        (Method::PATCH, json!({ "active": false }), false),
        (
            Method::PUT,
            json!({ "userName": "alice@acme.com", "Active": "true" }),
            true,
        ),
        // A PUT that says nothing of active leaves it.
        (
            Method::PUT,
            json!({ "userName": "alice@acme.com", "displayName": "Alice A" }),
            true,
        ),
    ] {
        let (status, _, body) = send(
            &identity,
            scim_send(method.clone(), &user, "bearer-a", &body)?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{method} {body}");
        assert_eq!(body["active"], json!(active), "{method} {body}");
    }

    // Below the plan, deprovisioning still goes through in the same words.
    if let Some(c) = state.project_connections.write().get_mut(&id) {
        c.below_plan = true;
    }
    let (status, _, body) = send(
        &identity,
        scim_send(
            Method::PATCH,
            &user,
            "bearer-a",
            &ops(json!([{ "op": "Replace", "value": { "active": "False", "displayName": "Mallory" } }])),
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&body["active"], &body["displayName"]),
        (&json!(false), &json!("Alice A"))
    );
    let (status, _, body) = send(
        &identity,
        scim_send(
            Method::PUT,
            &user,
            "bearer-a",
            &json!({ "active": "false", "displayName": "Mallory" }),
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&body["active"], &body["displayName"]),
        (&json!(false), &json!("Alice A"))
    );
    // ... and nothing else does: reactivating, or a boolean for another attribute.
    for body in [
        ops(json!([{ "op": "replace", "path": "active", "value": true }])),
        ops(
            json!([{ "op": "replace", "path": "emails[type eq \"work\"].primary", "value": false }]),
        ),
    ] {
        let (status, _, _) = send(
            &identity,
            scim_send(Method::PATCH, &user, "bearer-a", &body)?,
        )
        .await?;
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    }
    Ok(())
}

fn member_ids(group: &Value) -> Vec<String> {
    let mut ids: Vec<String> = group["members"]
        .as_array()
        .map(|members| {
            members
                .iter()
                .filter_map(|m| m["value"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

/// Node (`planScimGroupPatch`, `getMemberIdsFromMemberFilter`,
/// `toComparableUserId`) removes a group member named by a `remove` of
/// `members` with values, or by a `members[value eq "..."]` filter path (how
/// Okta removes one), joined by `or`, comparing ids trimmed and without regard
/// to case. A member the identity provider removed must not keep the group.
#[tokio::test]
async fn group_member_removals_take_the_member_out() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let id = conn.id;
    let state = state_with(trial_license(), vec![conn], vec![]);
    let identity = build_scim_identity_router(state);
    let mut ids = Vec::new();
    for name in [
        "alice@acme.com",
        "bob@acme.com",
        "carol@acme.com",
        "dan@acme.com",
        "erin@acme.com",
    ] {
        let (_, _, user) = send(
            &identity,
            scim_send(
                Method::POST,
                &format!("/scim/v2/{id}/Users"),
                "bearer-a",
                &json!({ "userName": name }),
            )?,
        )
        .await?;
        ids.push(user["id"].as_str().ok_or("id")?.to_string());
    }
    let members: Vec<Value> = ids.iter().map(|i| json!({ "value": i })).collect();
    let (status, _, group) = send(
        &identity,
        scim_send(
            Method::POST,
            &format!("/scim/v2/{id}/Groups"),
            "bearer-a",
            &json!({ "displayName": "Engineering", "members": members }),
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let group_uri = format!(
        "/scim/v2/{id}/Groups/{}",
        group["id"].as_str().ok_or("group id")?
    );
    let patch = |operations: Value| json!({ "Operations": operations });

    let mut expected = ids.clone();
    expected.sort();
    for (operations, removed) in [
        // Okta: the member named in the path, in any case.
        (
            json!([{ "op": "remove", "path": format!("members[value eq \"{}\"]", ids[0].to_uppercase()) }]),
            vec![ids[0].clone()],
        ),
        // Two at once, joined by `or`.
        (
            json!([{ "op": "Remove", "path": format!("Members [ value eq \"{}\" OR value  eq \"{}\" ]", ids[1], ids[2]) }]),
            vec![ids[1].clone(), ids[2].clone()],
        ),
        // Entra ID: the members as values, one as a lone object, trimmed.
        (
            json!([{ "op": "remove", "path": "members", "value": { "value": format!(" {} ", ids[3].to_uppercase()) } }]),
            vec![ids[3].clone()],
        ),
        // Not a member filter: nothing is removed.
        (
            json!([
                { "op": "remove", "path": format!("members[display eq \"{}\"]", ids[4]) },
                { "op": "remove", "path": format!("members[value eq \"{}\" and value eq \"x\"]", ids[4]) },
                { "op": "remove", "path": "members", "value": [{ "value": "   " }, "not-a-member-object"] },
                { "op": "add", "path": format!("members[value eq \"{}\"]", ids[4]) },
            ]),
            vec![],
        ),
    ] {
        let (status, _, group) = send(
            &identity,
            scim_send(
                Method::PATCH,
                &group_uri,
                "bearer-a",
                &patch(operations.clone()),
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{operations}");
        expected.retain(|m| !removed.contains(m));
        assert_eq!(member_ids(&group), expected, "{operations}");
    }
    Ok(())
}

const INVALID_CLIENT: &str = "The client ID is not a SCIM connection's, or the client secret is not one of its secrets, or that secret has expired.";

/// Node (`SCIMOAuthToken.ts`) answers every refusal as RFC 6749 §5.2 asks: an
/// `error` code with an `error_description`, never cached, and a 401 to a
/// client that used HTTP Basic says which scheme to use.
#[tokio::test]
async fn token_refusals_say_what_node_says() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let id = conn.id.to_string();
    let identity = build_scim_identity_router(state_with(trial_license(), vec![conn], vec![]));
    let refusal = |error: &str, description: &str| json!({ "error": error, "error_description": description });
    for (authorization, form, status, body, challenged) in [
        (None, String::new(), StatusCode::BAD_REQUEST, refusal("invalid_request", "grant_type is required: client_credentials."), false),
        (
            None,
            format!("grant_type=password&client_id={id}&client_secret=secret-a"),
            StatusCode::BAD_REQUEST,
            refusal("unsupported_grant_type", "SCIM connections take the client_credentials grant only."),
            false,
        ),
        (
            Some(basic(&id, "secret-a")),
            "grant_type=client_credentials&client_secret=secret-a".to_string(),
            StatusCode::BAD_REQUEST,
            refusal(
                "invalid_request",
                "Authenticate the client with HTTP Basic or with client_id and client_secret in the body, not both.",
            ),
            false,
        ),
        (
            None,
            format!("grant_type=client_credentials&client_id={id}"),
            StatusCode::UNAUTHORIZED,
            refusal(
                "invalid_client",
                "Authenticate the client: HTTP Basic with the client ID and secret, or client_id and client_secret in the body.",
            ),
            false,
        ),
        (
            None,
            format!("grant_type=client_credentials&client_id={id}&client_secret=wrong"),
            StatusCode::UNAUTHORIZED,
            refusal("invalid_client", INVALID_CLIENT),
            false,
        ),
        (
            Some(basic("client-z", "secret-a")),
            "grant_type=client_credentials".to_string(),
            StatusCode::UNAUTHORIZED,
            refusal("invalid_client", INVALID_CLIENT),
            true,
        ),
    ] {
        let (got_status, headers, got_body) =
            send(&identity, token_request(authorization.as_deref(), &form)?).await?;
        assert_eq!((got_status, &got_body), (status, &body), "{form}");
        assert_eq!(
            headers.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(headers.get(header::PRAGMA).and_then(|v| v.to_str().ok()), Some("no-cache"));
        assert_eq!(
            headers.get(header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok()),
            challenged.then_some("Basic realm=\"OneUptime SCIM\""),
            "{form}"
        );
    }
    Ok(())
}

/// Node's client ID is the connection's id (`findClient`): written as
/// `ObjectID.isValidUUID` takes one, a project's connection's or a status
/// page's, and its secret is one of the connection's only until it expires
/// (`matchScimClientSecret`). Anything else is the same `invalid_client`.
#[tokio::test]
async fn token_route_knows_clients_by_connection_and_live_secret() -> TestResult {
    let now = Utc::now();
    let conn = connection("project-a", "bearer-a", "secret-a");
    let page = connection("project-a", "bearer-p", "secret-p");
    let mut rotated = connection("project-a", "bearer-r", "secret-old");
    rotated.rotate_oauth_secret("secret-new", now);
    let mut expired = connection("project-a", "bearer-e", "secret-e");
    expired.oauth_client_secret_expires_at = Some(now - ChronoDuration::seconds(1));
    let mut timeless = connection("project-a", "bearer-t", "secret-t");
    timeless.oauth_client_secret_expires_at = None;
    // A connection whose secret is the empty one: Node never matches it.
    let empty = connection("project-a", "bearer-z", "");
    let ids = [&conn, &page, &rotated, &expired, &timeless, &empty].map(|c| c.id);
    let state = state_with(
        trial_license(),
        vec![conn.clone(), rotated, expired, timeless, empty],
        vec![page.clone()],
    );
    let identity = build_scim_identity_router(Arc::clone(&state));
    let [conn_id, page_id, rotated_id, expired_id, timeless_id, empty_id] = ids;
    for (client_id, secret, issued) in [
        (conn_id.to_string(), "secret-a", true),
        (conn_id.to_string().to_uppercase(), "secret-a", true),
        (conn_id.simple().to_string(), "secret-a", false),
        (conn_id.braced().to_string(), "secret-a", false),
        (Uuid::new_v4().to_string(), "secret-a", false),
        (page_id.to_string(), "secret-p", true),
        (page_id.to_string(), "secret-a", false),
        (rotated_id.to_string(), "secret-new", true),
        (rotated_id.to_string(), "secret-old", true),
        (expired_id.to_string(), "secret-e", false),
        (timeless_id.to_string(), "secret-t", false),
        (empty_id.to_string(), "", false),
    ] {
        let form = format!(
            "grant_type=client_credentials&client_id={}&client_secret={secret}",
            encode_query(&client_id)
        );
        let (status, _, body) = send(&identity, token_request(None, &form)?).await?;
        if issued {
            assert_eq!(status, StatusCode::OK, "{client_id} {secret}");
            assert_eq!(body["expires_in"], json!(3600));
        } else {
            assert_eq!(
                (status, body),
                (
                    StatusCode::UNAUTHORIZED,
                    json!({ "error": "invalid_client", "error_description": INVALID_CLIENT })
                ),
                "{client_id} {secret}"
            );
        }
    }

    // The token names the connection and its type, so it works on that
    // connection's routes only.
    let issued = |client_id: Uuid, secret: &'static str| {
        let identity = identity.clone();
        async move {
            let form = format!(
                "grant_type=client_credentials&client_id={client_id}&client_secret={secret}"
            );
            let (_, _, body) = send(&identity, token_request(None, &form)?).await?;
            let token = body["access_token"].as_str().ok_or("access_token")?;
            Ok::<_, Box<dyn std::error::Error>>(format!("Bearer {token}"))
        }
    };
    let project_token = issued(conn_id, "secret-a").await?;
    let page_token = issued(page_id, "secret-p").await?;
    let users = format!("/scim/v2/{conn_id}/Users");
    let page_users = format!("/status-page-scim/v2/{page_id}/Users");
    for (uri, bearer, status) in [
        (&users, &project_token, StatusCode::OK),
        (&page_users, &page_token, StatusCode::OK),
        (&users, &page_token, StatusCode::UNAUTHORIZED),
        (&page_users, &project_token, StatusCode::UNAUTHORIZED),
    ] {
        let request = Request::builder()
            .uri(uri.as_str())
            .header(header::AUTHORIZATION, bearer.as_str())
            .body(Body::empty())?;
        let (got, _, _) = send(&identity, request).await?;
        assert_eq!(got, status, "{uri}");
    }
    Ok(())
}

/// Node (`SCIMOAuthToken.ts`, `getClientCredentials`) takes the client's
/// credentials by HTTP Basic whatever the scheme's case, base64 read as Node
/// reads it (padding optional, other characters skipped), each half
/// form-decoded as RFC 6749 §2.3.1 asks; the body may name the same
/// `client_id` again. An `Authorization: Basic` header always means Basic: the
/// body's credentials never stand in for a malformed one.
#[tokio::test]
async fn token_route_takes_the_credentials_node_takes() -> TestResult {
    let conn = connection("project-a", "bearer-a", "s3cr3t+/=%:é two");
    let id = conn.id.to_string();
    let identity = build_scim_identity_router(state_with(trial_license(), vec![conn], vec![]));
    let encoded = |text: &str| BASE64_STD.encode(text);
    let form_encoded_secret = "s3cr3t%2B%2F%3D%25%3A%C3%A9+two";
    let grant = "grant_type=client_credentials";
    for (authorization, form) in [
        (
            format!("basic {}", encoded(&format!("{id}:{form_encoded_secret}"))),
            grant.to_string(),
        ),
        (
            format!(
                "BASIC  {} ",
                encoded(&format!("{id}:{form_encoded_secret}")).trim_end_matches('=')
            ),
            format!("{grant}&client_id={id}"),
        ),
        (
            {
                let text = encoded(&format!("{id}:{form_encoded_secret}"));
                format!("Basic {}!*\t{}", &text[..4], &text[4..])
            },
            grant.to_string(),
        ),
    ] {
        let (status, headers, body) =
            send(&identity, token_request(Some(&authorization), &form)?).await?;
        assert_eq!(status, StatusCode::OK, "{authorization} {body}");
        assert_eq!(body["token_type"], json!("Bearer"));
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
    }

    let refusal = |error: &str, description: &str| json!({ "error": error, "error_description": description });
    for (authorization, form, status, body) in [
        (
            basic(&id, form_encoded_secret),
            format!("{grant}&client_id={}", Uuid::new_v4()),
            StatusCode::BAD_REQUEST,
            refusal("invalid_request", "The client_id in the body is not the one HTTP Basic names."),
        ),
        // A header that is not Basic credentials does not let the body's in.
        (
            "Basic !!!".to_string(),
            format!("{grant}&client_id={id}&client_secret={form_encoded_secret}"),
            StatusCode::BAD_REQUEST,
            refusal(
                "invalid_request",
                "Authenticate the client with HTTP Basic or with client_id and client_secret in the body, not both.",
            ),
        ),
        ("Basic !!!".to_string(), grant.to_string(), StatusCode::UNAUTHORIZED, refusal("invalid_client", INVALID_CLIENT)),
        (basic(&id, "%zz"), grant.to_string(), StatusCode::UNAUTHORIZED, refusal("invalid_client", INVALID_CLIENT)),
        (basic("%E9", "secret"), grant.to_string(), StatusCode::UNAUTHORIZED, refusal("invalid_client", INVALID_CLIENT)),
        (basic(&id, "%+1"), grant.to_string(), StatusCode::UNAUTHORIZED, refusal("invalid_client", INVALID_CLIENT)),
        (basic(&id, "%4"), grant.to_string(), StatusCode::UNAUTHORIZED, refusal("invalid_client", INVALID_CLIENT)),
    ] {
        let (got_status, headers, got_body) = send(&identity, token_request(Some(&authorization), &form)?).await?;
        assert_eq!((got_status, &got_body), (status, &body), "{authorization} {form}");
        // Node names the Basic scheme only to a client whose Basic credentials it could read.
        assert_eq!(headers.get(header::WWW_AUTHENTICATE), None, "{authorization}");
    }
    Ok(())
}

/// When Node signed the tokens below: 2026-10-18T12:00:00Z.
const NODE_SIGNED_AT: i64 = 1_792_324_800;

/// The connection Node signed them for, its id as Node's caller wrote it.
const NODE_CONNECTION: &str = "3F000000-0000-4000-8000-0000000000AB";

/// Another connection.
const OTHER_CONNECTION: &str = "3f000000-0000-4000-8000-0000000000cd";

/// The key Node signed them with: `ENCRYPTION_SECRET`, as an operator sets it.
fn node_signing_key() -> TokenSigningKey {
    TokenSigningKey::from_encryption_secret(Some("ou-ee-scim-access-token-tests"))
}

/// The secret Node issued them with: the hash a connection keeps of its client
/// secret `scim-client-secret-a`.
fn node_secret_hash() -> String {
    ScimConnectionConfig::hash_secret("scim-client-secret-a")
}

// Tokens Node signed: `signScimAccessToken` and `JSONWebToken.signJsonPayload`
// run with ts-node at NODE_SIGNED_AT, each written out split at its dots.

/// `signScimAccessToken` for `NODE_CONNECTION`, a project's connection.
const NODE_PROJECT_JWT: &str = concat!(
    "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
    ".",
    "eyJwdXJwb3NlIjoic2NpbS1hY2Nlc3MtdG9rZW4iLCJzY2ltQ29ubmVjdGlvbklkIjoiM2Yw",
    "MDAwMDAtMDAwMC00MDAwLTgwMDAtMDAwMDAwMDAwMGFiIiwic2NpbUNvbm5lY3Rpb25UeXBl",
    "IjoicHJvamVjdCIsInNlY3JldCI6Ijk3ZTNkODcyMWMyYzZmOTgxMGIzODJkMjJhYzJmMGY1",
    "N2FhMmJmYWI5Yjg1YTllYzcyNjM0MjM5MGY5NWJkZjMiLCJpYXQiOjE3OTIzMjQ4MDAsImV4",
    "cCI6MTc5MjMyODQwMH0",
    ".",
    "jBQq-RAICwuZVuPBLrk7piocQfPYnBZtg1HwHcRRIG4"
);

/// `signScimAccessToken` for `NODE_CONNECTION`, a status page's connection.
const NODE_STATUS_PAGE_JWT: &str = concat!(
    "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
    ".",
    "eyJwdXJwb3NlIjoic2NpbS1hY2Nlc3MtdG9rZW4iLCJzY2ltQ29ubmVjdGlvbklkIjoiM2Yw",
    "MDAwMDAtMDAwMC00MDAwLTgwMDAtMDAwMDAwMDAwMGFiIiwic2NpbUNvbm5lY3Rpb25UeXBl",
    "Ijoic3RhdHVzLXBhZ2UiLCJzZWNyZXQiOiI5N2UzZDg3MjFjMmM2Zjk4MTBiMzgyZDIyYWMy",
    "ZjBmNTdhYTJiZmFiOWI4NWE5ZWM3MjYzNDIzOTBmOTViZGYzIiwiaWF0IjoxNzkyMzI0ODAw",
    "LCJleHAiOjE3OTIzMjg0MDB9",
    ".",
    "0k-G5JucWgkN4p00M6bEuCD3aOITY4wyQ4GZlfo2Zb4"
);

/// `signScimAccessToken` for `OTHER_CONNECTION`, a project's connection.
const NODE_OTHER_CONNECTION_JWT: &str = concat!(
    "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
    ".",
    "eyJwdXJwb3NlIjoic2NpbS1hY2Nlc3MtdG9rZW4iLCJzY2ltQ29ubmVjdGlvbklkIjoiM2Yw",
    "MDAwMDAtMDAwMC00MDAwLTgwMDAtMDAwMDAwMDAwMGNkIiwic2NpbUNvbm5lY3Rpb25UeXBl",
    "IjoicHJvamVjdCIsInNlY3JldCI6Ijk3ZTNkODcyMWMyYzZmOTgxMGIzODJkMjJhYzJmMGY1",
    "N2FhMmJmYWI5Yjg1YTllYzcyNjM0MjM5MGY5NWJkZjMiLCJpYXQiOjE3OTIzMjQ4MDAsImV4",
    "cCI6MTc5MjMyODQwMH0",
    ".",
    "BpS9_yU5Th0ozIcEeTmDrwX_nn9CJ0OdHpusWI36op0"
);

/// `signJsonPayload` of the claims of `NODE_PROJECT_JWT` but for another
/// purpose, `user-session`.
const NODE_OTHER_PURPOSE_JWT: &str = concat!(
    "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
    ".",
    "eyJwdXJwb3NlIjoidXNlci1zZXNzaW9uIiwic2NpbUNvbm5lY3Rpb25JZCI6IjNmMDAwMDAw",
    "LTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDBhYiIsInNjaW1Db25uZWN0aW9uVHlwZSI6InBy",
    "b2plY3QiLCJzZWNyZXQiOiI5N2UzZDg3MjFjMmM2Zjk4MTBiMzgyZDIyYWMyZjBmNTdhYTJi",
    "ZmFiOWI4NWE5ZWM3MjYzNDIzOTBmOTViZGYzIiwiaWF0IjoxNzkyMzI0ODAwLCJleHAiOjE3",
    "OTIzMjg0MDB9",
    ".",
    "zDriMpgF-AJ3Qi8NCFpsD1v8hhZm5JMiBCeTK_ouQi8"
);

fn node_signed_at() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::from_timestamp(NODE_SIGNED_AT, 0).ok_or("NODE_SIGNED_AT")?)
}

/// What Node's `readScimAccessToken` says of each token Node signed, the
/// fingerprint of the secret included, is what is read here: a token for the
/// connection, its id written in either case, names the connection's type and
/// the secret's fingerprint until the second it expires; a token for another
/// connection or another purpose, or one checked with another key, names
/// nothing.
#[test]
fn tokens_node_signs_are_read_as_node_reads_them() -> TestResult {
    let key = node_signing_key();
    let at = node_signed_at()?;
    let fingerprint = scim_client_secret_fingerprint(&node_secret_hash());
    let of = |connection_type| {
        Some(ScimAccessTokenClaims {
            connection_type,
            secret_fingerprint: fingerprint.clone(),
        })
    };
    let lower = NODE_CONNECTION.to_lowercase();
    let last_second = at + ChronoDuration::seconds(3599);
    let expiry = at + ChronoDuration::seconds(3600);
    for (token, connection_id, now, read) in [
        (
            NODE_PROJECT_JWT,
            NODE_CONNECTION,
            at,
            of(ScimConnectionType::Project),
        ),
        (
            NODE_PROJECT_JWT,
            lower.as_str(),
            at,
            of(ScimConnectionType::Project),
        ),
        (
            NODE_PROJECT_JWT,
            NODE_CONNECTION,
            last_second,
            of(ScimConnectionType::Project),
        ),
        (NODE_PROJECT_JWT, NODE_CONNECTION, expiry, None),
        (NODE_PROJECT_JWT, OTHER_CONNECTION, at, None),
        (
            NODE_STATUS_PAGE_JWT,
            NODE_CONNECTION,
            at,
            of(ScimConnectionType::StatusPage),
        ),
        (NODE_STATUS_PAGE_JWT, OTHER_CONNECTION, at, None),
        (NODE_OTHER_CONNECTION_JWT, NODE_CONNECTION, at, None),
        (
            NODE_OTHER_CONNECTION_JWT,
            OTHER_CONNECTION,
            at,
            of(ScimConnectionType::Project),
        ),
        (NODE_OTHER_PURPOSE_JWT, NODE_CONNECTION, at, None),
    ] {
        assert_eq!(
            read_scim_access_token(&key, token, connection_id, now),
            read,
            "{connection_id} {now}"
        );
        assert_eq!(
            read_scim_access_token(&signing_key(), token, connection_id, now),
            None
        );
    }
    Ok(())
}

/// A token issued here is the one Node issues (`signScimAccessToken`): the
/// same header and claims, the connection's id lowercased, signed HS256 with
/// the installation's key as `jsonwebtoken` signs, so Node reads it.
#[test]
fn tokens_signed_here_are_the_ones_node_signs() -> TestResult {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
    use hmac::{Hmac, Mac};

    let at = node_signed_at()?;
    let part = |token: &str, index: usize| -> Result<Value, Box<dyn std::error::Error>> {
        let segment = token.split('.').nth(index).ok_or("segment")?;
        Ok(serde_json::from_slice(&BASE64_URL.decode(segment)?)?)
    };
    for (connection_type, node_token) in [
        (ScimConnectionType::Project, NODE_PROJECT_JWT),
        (ScimConnectionType::StatusPage, NODE_STATUS_PAGE_JWT),
    ] {
        let token = sign_scim_access_token(
            &node_signing_key(),
            NODE_CONNECTION,
            connection_type,
            &node_secret_hash(),
            at,
        )?;
        assert_eq!(part(&token, 0)?, part(node_token, 0)?);
        assert_eq!(part(&token, 1)?, part(node_token, 1)?);
        let (signed, signature) = token.rsplit_once('.').ok_or("signature")?;
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"ou-ee-scim-access-token-tests")?;
        mac.update(signed.as_bytes());
        assert_eq!(
            BASE64_URL.decode(signature)?,
            mac.finalize().into_bytes().to_vec()
        );
    }
    Ok(())
}

const BEARER_REQUIRED: &str = "Bearer token is required for SCIM authentication";
const NOT_FOUND: &str = "Invalid bearer token or SCIM configuration not found";
const SECRET_ENDED: &str = "The client secret this access token was issued with has expired, or is no longer one of the connection's secrets. Request a new access token with a current client secret.";

/// Node (`SCIMAuthorization.ts`, `sendScimError`) refuses a SCIM request
/// without `Bearer ` credentials, with credentials no connection at that id
/// takes, and with an access token whose client secret is gone, each in its
/// own words, as a SCIM `401` naming the Bearer scheme.
#[tokio::test]
async fn scim_authentication_refusals_say_what_node_says() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let page = connection("project-a", "bearer-p", "secret-p");
    let (id, page_id) = (conn.id, page.id);
    let state = state_with(trial_license(), vec![conn], vec![page]);
    let identity = build_scim_identity_router(Arc::clone(&state));
    let (_, _, issued) = send(
        &identity,
        token_request(
            None,
            &format!("grant_type=client_credentials&client_id={id}&client_secret=secret-a"),
        )?,
    )
    .await?;
    let access_token = issued["access_token"].as_str().ok_or("token")?.to_string();
    let users = format!("/scim/v2/{id}/Users");
    let page_users = format!("/status-page-scim/v2/{page_id}/Users");
    let stored_hash = ScimConnectionConfig::hash_secret("bearer-a");
    let simple_id_users = format!("/scim/v2/{}/Users", id.simple());

    // Tokens signed with the installation's key that are not this
    // connection's access token: for the connection as the other type of
    // connection, for another connection, for another purpose, expired, too
    // long, naming a type there is not or a secret that is not text, and one
    // signed with another key. Each is tried as a bearer token, which it is not.
    let now = Utc::now();
    let secret_hash = ScimConnectionConfig::hash_secret("secret-a");
    let page_secret_hash = ScimConnectionConfig::hash_secret("secret-p");
    let signed = |claims: Value, issued_at| -> Result<String, Box<dyn std::error::Error>> {
        let claims = claims.as_object().cloned().ok_or("claims")?;
        let token = JsonWebToken::sign_json_payload(&signing_key(), claims, 3600, Some(issued_at))?;
        Ok(format!("Bearer {token}"))
    };
    let claims = |purpose: &str, connection: &str, connection_type: Value, secret: Value| {
        json!({
            "purpose": purpose,
            "scimConnectionId": connection,
            "scimConnectionType": connection_type,
            "secret": secret,
        })
    };
    let fingerprint = json!(scim_client_secret_fingerprint(&secret_hash));
    let (id_text, page_text) = (id.to_string(), page_id.to_string());
    let as_type = |connection: &str, connection_type, hash: &str| {
        sign_scim_access_token(&signing_key(), connection, connection_type, hash, now)
            .map(|token| format!("Bearer {token}"))
    };
    let not_access_tokens = [
        (
            users.clone(),
            as_type(&id_text, ScimConnectionType::StatusPage, &secret_hash)?,
        ),
        (
            page_users.clone(),
            as_type(&page_text, ScimConnectionType::Project, &page_secret_hash)?,
        ),
        (
            users.clone(),
            as_type(&page_text, ScimConnectionType::Project, &secret_hash)?,
        ),
        (
            users.clone(),
            signed(
                claims(
                    "user-session",
                    &id_text,
                    json!("project"),
                    fingerprint.clone(),
                ),
                now,
            )?,
        ),
        (
            users.clone(),
            signed(
                claims(
                    "scim-access-token",
                    &id_text,
                    json!("project"),
                    fingerprint.clone(),
                ),
                now - ChronoDuration::hours(2),
            )?,
        ),
        (
            users.clone(),
            signed(
                claims(
                    "scim-access-token",
                    &id_text,
                    json!("organization"),
                    fingerprint.clone(),
                ),
                now,
            )?,
        ),
        (
            users.clone(),
            signed(
                claims("scim-access-token", &id_text, json!("project"), json!(7)),
                now,
            )?,
        ),
        (
            users.clone(),
            signed(
                claims(
                    "scim-access-token",
                    &id_text,
                    json!("project"),
                    json!("f".repeat(4096)),
                ),
                now,
            )?,
        ),
        (
            users.clone(),
            format!(
                "Bearer {}",
                sign_scim_access_token(
                    &node_signing_key(),
                    &id_text,
                    ScimConnectionType::Project,
                    &secret_hash,
                    now
                )?
            ),
        ),
    ];

    let request = |uri: &str, authorization: Option<&str>| {
        let builder = Request::builder().uri(uri);
        match authorization {
            Some(value) => builder.header(header::AUTHORIZATION, value),
            None => builder,
        }
        .body(Body::empty())
    };
    for (uri, authorization, detail) in [
        (users.as_str(), None, BEARER_REQUIRED),
        (users.as_str(), Some("bearer bearer-a"), BEARER_REQUIRED),
        (users.as_str(), Some("Bearer "), BEARER_REQUIRED),
        (page_users.as_str(), None, BEARER_REQUIRED),
        (
            "/scim/v2/not-a-uuid/Users",
            Some("Bearer bearer-a"),
            NOT_FOUND,
        ),
        (
            &format!("/scim/v2/{}/Users", Uuid::new_v4()),
            Some("Bearer bearer-a"),
            NOT_FOUND,
        ),
        (users.as_str(), Some("Bearer bearer-b"), NOT_FOUND),
        (
            users.as_str(),
            Some(&format!("Bearer {stored_hash}")),
            NOT_FOUND,
        ),
        (page_users.as_str(), Some("Bearer bearer-a"), NOT_FOUND),
        // Node takes a connection's id only hyphenated (`ObjectID.isValidUUID`).
        (simple_id_users.as_str(), Some("Bearer bearer-a"), NOT_FOUND),
    ]
    .into_iter()
    .chain(
        not_access_tokens
            .iter()
            .map(|(uri, bearer)| (uri.as_str(), Some(bearer.as_str()), NOT_FOUND)),
    ) {
        let (status, headers, body) = send(&identity, request(uri, authorization)?).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} {authorization:?}");
        assert_eq!(
            (&body["status"], &body["detail"]),
            (&json!("401"), &json!(detail)),
            "{uri} {authorization:?}"
        );
        assert_eq!(
            headers
                .get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer realm=\"OneUptime SCIM\"")
        );
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/scim+json")
        );
    }

    // The token the connection issued, and one signed for it as its own
    // type, whatever the case of its id, works until its secret ends.
    let bearer = format!("Bearer {access_token}");
    let upper_users = format!("/scim/v2/{}/Users", id_text.to_uppercase());
    for (uri, bearer) in [
        (&users, bearer.clone()),
        (&upper_users, bearer.clone()),
        (
            &users,
            as_type(
                &id_text.to_uppercase(),
                ScimConnectionType::Project,
                &secret_hash,
            )?,
        ),
        (
            &page_users,
            as_type(
                &page_text,
                ScimConnectionType::StatusPage,
                &page_secret_hash,
            )?,
        ),
    ] {
        let (status, _, _) = send(&identity, request(uri, Some(&bearer))?).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    let secret_ended = |connections: &RwLock<HashMap<Uuid, ScimConnectionConfig>>,
                        id,
                        end: &dyn Fn(&mut ScimConnectionConfig)| {
        if let Some(c) = connections.write().get_mut(&id) {
            end(c);
        }
    };
    // The secret the token was issued with expires; then, live again, is
    // rotated out twice.
    let page_bearer = as_type(
        &page_text,
        ScimConnectionType::StatusPage,
        &page_secret_hash,
    )?;
    secret_ended(&state.status_page_connections, page_id, &|c| {
        c.oauth_client_secret_expires_at = Some(Utc::now());
    });
    let (status, headers, body) =
        send(&identity, request(&page_users, Some(&page_bearer))?).await?;
    assert_eq!(
        (status, &body["detail"]),
        (StatusCode::UNAUTHORIZED, &json!(SECRET_ENDED))
    );
    assert!(headers.contains_key(header::WWW_AUTHENTICATE));
    secret_ended(&state.project_connections, id, &|c| {
        c.rotate_oauth_secret("secret-b", Utc::now());
    });
    let (status, _, _) = send(&identity, request(&users, Some(&bearer))?).await?;
    assert_eq!(status, StatusCode::OK);
    secret_ended(&state.project_connections, id, &|c| {
        c.rotate_oauth_secret("secret-c", Utc::now());
    });
    let (status, _, body) = send(&identity, request(&users, Some(&bearer))?).await?;
    assert_eq!(
        (status, &body["detail"]),
        (StatusCode::UNAUTHORIZED, &json!(SECRET_ENDED))
    );
    Ok(())
}

/// Node creates a user as `readScimUserResource` reads the body
/// (`createProjectScimUser`): an identity provider that provisions someone
/// inactive with `"active": "False"` (or `"Active": false`) gets an inactive
/// user, never an active one.
#[tokio::test]
async fn users_created_inactive_stay_inactive() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let page = connection("project-a", "bearer-p", "secret-p");
    let (id, page_id) = (conn.id, page.id);
    let identity = build_scim_identity_router(state_with(trial_license(), vec![conn], vec![page]));
    for (uri, bearer, body, active) in [
        (
            format!("/scim/v2/{id}/Users"),
            "bearer-a",
            json!({ "userName": "a@acme.com", "active": "False" }),
            false,
        ),
        (
            format!("/scim/v2/{id}/Users"),
            "bearer-a",
            json!({ "userName": "b@acme.com", "Active": false }),
            false,
        ),
        (
            format!("/scim/v2/{id}/Users"),
            "bearer-a",
            json!({ "userName": "c@acme.com", "active": "maybe" }),
            true,
        ),
        (
            format!("/scim/v2/{id}/Users"),
            "bearer-a",
            json!({ "userName": "d@acme.com" }),
            true,
        ),
        (
            format!("/status-page-scim/v2/{page_id}/Users"),
            "bearer-p",
            json!({ "userName": "e@acme.com", "active": " false " }),
            false,
        ),
    ] {
        let (status, _, user) =
            send(&identity, scim_send(Method::POST, &uri, bearer, &body)?).await?;
        assert_eq!(
            (status, &user["active"]),
            (StatusCode::CREATED, &json!(active)),
            "{body}"
        );
    }
    Ok(())
}

/// `parse_scim_filter` reads equalities joined by `and`, value paths and JSON
/// strings with escapes, and refuses anything else without guessing.
#[test]
fn filters_are_read_or_refused_whole() -> TestResult {
    let terms = parse_scim_filter(
        r#"emails[type eq "work"] and userName eq "a\"b" and active eq false and x eq 42"#,
    )?;
    let read: Vec<(String, Option<String>, Value)> = terms
        .into_iter()
        .map(|t| (t.attribute, t.sub_attribute, t.value))
        .collect();
    assert_eq!(
        read,
        vec![
            (
                "emails".to_string(),
                Some("type".to_string()),
                json!("work")
            ),
            ("username".to_string(), None, json!("a\"b")),
            ("active".to_string(), None, json!(false)),
            ("x".to_string(), None, json!(42)),
        ]
    );
    for refused in [
        r#"(userName eq "a")"#,
        r#"emails[type eq "work""#,
        r#"userName eq "a" and "#,
        r#""x" eq "y""#,
        r#"userName "x""#,
        "userName eq",
        r#"userName eq "abc"#,
        r#"userName eq "\q""#,
        "userName eq 4.5",
        r#"userName eq "a" or userName eq "b""#,
    ] {
        assert!(parse_scim_filter(refused).is_err(), "{refused}");
    }
    Ok(())
}

/// Below the plan a request with no body, a group PATCH that removes no
/// member and a Bulk request that is not all DELETEs are refused.
#[test]
fn below_the_plan_only_taking_access_away_goes_through() {
    let refused = BelowPlanDecision::Reject402;
    assert_eq!(
        evaluate_below_plan_scim(true, &Method::PUT, "Users", None),
        refused
    );
    assert_eq!(
        evaluate_below_plan_scim(
            true,
            &Method::PATCH,
            "Groups",
            Some(
                &json!({ "Operations": [{ "op": "add", "path": "members", "value": [{ "value": "u" }] }] })
            )
        ),
        refused
    );
    assert_eq!(
        evaluate_below_plan_scim(
            true,
            &Method::POST,
            "Bulk",
            Some(&json!({ "Operations": [{ "method": "POST" }] }))
        ),
        refused
    );
    assert_eq!(
        evaluate_below_plan_scim(false, &Method::POST, "Users", Some(&json!({}))),
        BelowPlanDecision::Allow
    );
}

/// The legacy bearer token and the client secrets: a connection without a
/// bearer token takes none; the current and the previous secret each work
/// alone; a wrong one never.
#[test]
fn connection_credentials_are_checked_one_by_one() {
    let now = Utc::now();
    let old = ScimConnectionConfig::hash_secret("secret-old");
    let current = ScimConnectionConfig::hash_secret("secret-a");
    let mut conn = connection("project-a", "bearer-a", "secret-a");
    conn.bearer_token_hash = None;
    assert!(!conn.verify_bearer_token("bearer-a"));
    conn.oauth_previous_client_secret_hash = Some(old.clone());
    conn.oauth_previous_client_secret_expires_at = Some(now + ChronoDuration::days(1));
    assert_eq!(
        conn.match_oauth_client_secret("secret-old", now),
        Some(old.clone())
    );
    assert_eq!(
        conn.match_oauth_client_secret("secret-a", now),
        Some(current)
    );
    assert_eq!(conn.match_oauth_client_secret("secret-x", now), None);
    conn.oauth_client_secret_hash = None;
    assert_eq!(conn.match_oauth_client_secret("secret-old", now), Some(old));
    // A secret works until the moment it expires, not at it.
    let expiry = now + ChronoDuration::days(1);
    assert_eq!(conn.match_oauth_client_secret("secret-old", expiry), None);
    conn.oauth_previous_client_secret_hash = None;
    assert_eq!(conn.match_oauth_client_secret("secret-old", now), None);
}

/// Node (`SCIMOAuthClientSecret.ts`): a new secret works for a year, and the
/// one it replaces stays on as the previous one, with the expiry it had, only
/// while it still works; deleting the previous one deletes its expiry too.
#[test]
fn rotation_keeps_the_secret_it_replaces_while_that_works() {
    let now = Utc::now();
    let year = now + ChronoDuration::days(365);
    let mut conn = connection("project-a", "bearer-a", "secret-a");
    let first_expiry = conn.oauth_client_secret_expires_at;
    conn.rotate_oauth_secret("secret-b", now);
    assert_eq!(
        (
            conn.oauth_client_secret_hash.clone(),
            conn.oauth_client_secret_expires_at,
            conn.oauth_previous_client_secret_hash.clone(),
            conn.oauth_previous_client_secret_expires_at,
        ),
        (
            Some(ScimConnectionConfig::hash_secret("secret-b")),
            Some(year),
            Some(ScimConnectionConfig::hash_secret("secret-a")),
            first_expiry,
        )
    );
    // A year on, secret-b has expired: secret-c replaces it, and nothing
    // stays on.
    conn.rotate_oauth_secret("secret-c", year);
    assert_eq!(
        (
            conn.oauth_previous_client_secret_hash.clone(),
            conn.oauth_previous_client_secret_expires_at,
        ),
        (None, None)
    );
    conn.rotate_oauth_secret("secret-d", year);
    assert!(conn.oauth_previous_client_secret_expires_at.is_some());
    conn.clear_previous_oauth_secret();
    assert_eq!(
        (
            conn.oauth_previous_client_secret_hash,
            conn.oauth_previous_client_secret_expires_at,
        ),
        (None, None)
    );
}

/// Every SCIM route refuses a stranger before reading anything; each answers
/// its owner: lookups of what is not there are 404s, a user needs a
/// userName, and below the plan only what takes access away goes through.
#[tokio::test]
async fn scim_routes_refuse_strangers_and_answer_owners() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let page = connection("project-a", "bearer-p", "secret-p");
    let (id, page_id) = (conn.id, page.id);
    let state = state_with(trial_license(), vec![conn], vec![page]);
    assert_eq!(
        format!("{state:?}"),
        "ScimApiState { project_connections: 1, status_page_connections: 1 }"
    );
    let identity = build_scim_identity_router(Arc::clone(&state));
    let nobody = Value::Null;
    let base = format!("/scim/v2/{id}");
    let page_base = format!("/status-page-scim/v2/{page_id}");
    for (method, uri) in [
        (Method::GET, format!("{base}/ServiceProviderConfig")),
        (Method::GET, format!("{page_base}/ServiceProviderConfig")),
        (Method::GET, format!("{base}/Schemas")),
        (Method::GET, format!("{base}/ResourceTypes")),
        (Method::POST, format!("{base}/Bulk")),
        (Method::POST, format!("{base}/Users")),
        (Method::GET, format!("{base}/Users/u")),
        (Method::PUT, format!("{base}/Users/u")),
        (Method::PATCH, format!("{base}/Users/u")),
        (Method::DELETE, format!("{base}/Users/u")),
        (Method::DELETE, format!("{page_base}/Users/u")),
        (Method::GET, format!("{base}/Groups")),
        (Method::POST, format!("{base}/Groups")),
        (Method::GET, format!("{base}/Groups/g")),
        (Method::PATCH, format!("{base}/Groups/g")),
        (Method::DELETE, format!("{base}/Groups/g")),
    ] {
        let (status, _, body) = send(
            &identity,
            scim_send(method.clone(), &uri, "stranger", &json!({}))?,
        )
        .await?;
        assert_eq!(
            (status, &body["detail"]),
            (StatusCode::UNAUTHORIZED, &json!(NOT_FOUND)),
            "{method} {uri}"
        );
    }

    let ask = |method: Method, uri: String, body: Value| scim_send(method, &uri, "bearer-a", &body);
    let missing = |what: &str| {
        (
            StatusCode::NOT_FOUND,
            json!(format!("{what} not found or not part of this project")),
        )
    };
    for (method, uri, body, (status, detail)) in [
        (
            Method::GET,
            format!("{base}/Users/nobody"),
            nobody.clone(),
            missing("User"),
        ),
        (
            Method::PUT,
            format!("{base}/Users/nobody"),
            json!({}),
            missing("User"),
        ),
        (
            Method::PATCH,
            format!("{base}/Users/nobody"),
            json!({}),
            missing("User"),
        ),
        (
            Method::GET,
            format!("{base}/Groups/nothing"),
            nobody.clone(),
            missing("Group"),
        ),
        (
            Method::PATCH,
            format!("{base}/Groups/nothing"),
            json!({}),
            missing("Group"),
        ),
        (
            Method::POST,
            format!("{base}/Users"),
            json!({ "userName": "  " }),
            (StatusCode::BAD_REQUEST, json!("userName is required")),
        ),
    ] {
        let (got, _, answer) = send(&identity, ask(method.clone(), uri.clone(), body)?).await?;
        assert_eq!(
            (got, &answer["detail"]),
            (status, &detail),
            "{method} {uri}"
        );
    }

    let (_, _, user) = send(
        &identity,
        ask(
            Method::POST,
            format!("{base}/Users"),
            json!({ "userName": "alice@acme.com" }),
        )?,
    )
    .await?;
    let user_uri = format!("{base}/Users/{}", user["id"].as_str().ok_or("user id")?);
    let (status, _, fetched) = send(
        &identity,
        ask(Method::GET, user_uri.clone(), nobody.clone())?,
    )
    .await?;
    assert_eq!((status, &fetched), (StatusCode::OK, &user));
    let (_, _, group) = send(
        &identity,
        ask(
            Method::POST,
            format!("{base}/Groups"),
            json!({ "displayName": "Ops", "members": [{ "value": user["id"] }] }),
        )?,
    )
    .await?;
    let group_uri = format!("{base}/Groups/{}", group["id"].as_str().ok_or("group id")?);

    // Paths that say nothing of active or of members change nothing.
    let long_path = "a".repeat(300);
    let (status, _, patched) = send(
        &identity,
        ask(
            Method::PATCH,
            user_uri.clone(),
            json!({ "Operations": [{ "op": "replace", "path": long_path, "value": false }, { "op": "replace", "path": "active", "value": 0 }] }),
        )?,
    )
    .await?;
    assert_eq!((status, &patched["active"]), (StatusCode::OK, &json!(true)));
    let (status, _, kept) = send(
        &identity,
        ask(
            Method::PATCH,
            group_uri.clone(),
            json!({ "Operations": [
                { "op": "remove", "path": "members", "value": user["id"] },
                { "op": "remove", "path": "displayName" },
                { "op": "remove", "path": "members[value eq \"\"]" },
                { "op": "remove", "path": format!("members[value eq \"{}\"or value eq \"x\"]", user["id"].as_str().unwrap_or_default()) },
            ] }),
        )?,
    )
    .await?;
    assert_eq!(
        (status, member_ids(&kept)),
        (StatusCode::OK, member_ids(&group))
    );

    // Below the plan.
    if let Some(c) = state.project_connections.write().get_mut(&id) {
        c.below_plan = true;
    }
    for (method, uri, body, detail) in [
        (
            Method::PUT,
            user_uri.clone(),
            json!({ "displayName": "Mallory" }),
            "Upgrade your plan to update SCIM users",
        ),
        (
            Method::POST,
            format!("{base}/Groups"),
            json!({ "displayName": "New" }),
            "Upgrade your plan to create SCIM groups",
        ),
        (
            Method::PATCH,
            group_uri.clone(),
            json!({ "Operations": [{ "op": "add", "path": "members", "value": [{ "value": "u" }] }] }),
            "Upgrade your plan to modify SCIM groups",
        ),
        (
            Method::POST,
            format!("{base}/Bulk"),
            json!({ "Operations": [{ "method": "POST", "path": "/Users" }] }),
            "Upgrade your plan for non-DELETE SCIM bulk operations",
        ),
    ] {
        let (status, _, answer) = send(&identity, ask(method.clone(), uri.clone(), body)?).await?;
        assert_eq!(
            (status, &answer["detail"]),
            (StatusCode::PAYMENT_REQUIRED, &json!(detail)),
            "{method} {uri}"
        );
    }
    let (status, _, emptied) = send(
        &identity,
        ask(
            Method::PATCH,
            group_uri,
            json!({ "Operations": [
                { "op": "add", "path": "members", "value": [{ "value": "u" }] },
                { "op": "remove", "path": "members", "value": [{ "value": user["id"] }] },
            ] }),
        )?,
    )
    .await?;
    assert_eq!(
        (status, member_ids(&emptied)),
        (StatusCode::OK, Vec::<String>::new())
    );
    let (status, _, bulk) = send(
        &identity,
        ask(
            Method::POST,
            format!("{base}/Bulk"),
            json!({ "Operations": [{ "method": "DELETE", "path": "/Users/x" }] }),
        )?,
    )
    .await?;
    assert_eq!((status, &bulk["Operations"]), (StatusCode::OK, &json!([])));
    Ok(())
}

/// Node reads Basic credentials in either base64 alphabet.
#[tokio::test]
async fn basic_credentials_read_either_base64_alphabet() -> TestResult {
    // The client ID and ":" are 37 bytes, so after "ab", "???" and "??>"
    // encode to "Pz8/" and "Pz8+".
    let conn = connection("project-a", "bearer-a", "ab?????>");
    let id = conn.id;
    let identity = build_scim_identity_router(state_with(trial_license(), vec![conn], vec![]));
    let standard = BASE64_STD.encode(format!("{id}:ab?????>"));
    assert!(standard.ends_with("Pz8/Pz8+"));
    for encoded in [
        standard.clone(),
        standard.replace('/', "_").replace('+', "-"),
    ] {
        let (status, _, _) = send(
            &identity,
            token_request(
                Some(&format!("Basic {encoded}")),
                "grant_type=client_credentials",
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{encoded}");
    }
    Ok(())
}

/// Node answers a lookup, change or deletion of a user or group the
/// connection does not hold with a 404 (`deleteProjectScimUser`, the group
/// routes, `StatusPageSCIM.ts`), as RFC 7644 §3.6 asks of DELETE: an identity
/// provider learns its delete found nothing.
#[tokio::test]
async fn what_the_connection_does_not_hold_is_not_found() -> TestResult {
    let conn = connection("project-a", "bearer-a", "secret-a");
    let page = connection("project-a", "bearer-p", "secret-p");
    let (id, page_id) = (conn.id, page.id);
    let identity = build_scim_identity_router(state_with(trial_license(), vec![conn], vec![page]));
    let user_missing = "User not found or not part of this project";
    let group_missing = "Group not found or not part of this project";
    let base = format!("/scim/v2/{id}");
    let page_users = format!("/status-page-scim/v2/{page_id}/Users");
    for (method, uri, bearer, detail) in [
        (
            Method::DELETE,
            format!("{base}/Users/nobody"),
            "bearer-a",
            user_missing,
        ),
        (
            Method::GET,
            format!("{base}/Users/nobody"),
            "bearer-a",
            user_missing,
        ),
        (
            Method::PUT,
            format!("{base}/Users/nobody"),
            "bearer-a",
            user_missing,
        ),
        (
            Method::PATCH,
            format!("{base}/Users/nobody"),
            "bearer-a",
            user_missing,
        ),
        (
            Method::DELETE,
            format!("{base}/Groups/nothing"),
            "bearer-a",
            group_missing,
        ),
        (
            Method::GET,
            format!("{base}/Groups/nothing"),
            "bearer-a",
            group_missing,
        ),
        (
            Method::PATCH,
            format!("{base}/Groups/nothing"),
            "bearer-a",
            group_missing,
        ),
        (
            Method::DELETE,
            format!("{page_users}/nobody"),
            "bearer-p",
            "User not found",
        ),
    ] {
        let (status, _, body) = send(
            &identity,
            scim_send(method.clone(), &uri, bearer, &json!({}))?,
        )
        .await?;
        assert_eq!(
            (status, &body["detail"]),
            (StatusCode::NOT_FOUND, &json!(detail)),
            "{method} {uri}"
        );
    }

    // A deletion that finds its user or group is a 204, once.
    let (_, _, user) = send(
        &identity,
        scim_send(
            Method::POST,
            &format!("{base}/Users"),
            "bearer-a",
            &json!({ "userName": "a@acme.com" }),
        )?,
    )
    .await?;
    let (_, _, group) = send(
        &identity,
        scim_send(
            Method::POST,
            &format!("{base}/Groups"),
            "bearer-a",
            &json!({ "displayName": "Ops" }),
        )?,
    )
    .await?;
    let (_, _, page_user) = send(
        &identity,
        scim_send(
            Method::POST,
            &page_users,
            "bearer-p",
            &json!({ "userName": "p@acme.com" }),
        )?,
    )
    .await?;
    for (uri, bearer) in [
        (
            format!("{base}/Users/{}", user["id"].as_str().ok_or("user")?),
            "bearer-a",
        ),
        (
            format!("{base}/Groups/{}", group["id"].as_str().ok_or("group")?),
            "bearer-a",
        ),
        (
            format!(
                "{page_users}/{}",
                page_user["id"].as_str().ok_or("page user")?
            ),
            "bearer-p",
        ),
    ] {
        let (status, _, _) = send(
            &identity,
            scim_send(Method::DELETE, &uri, bearer, &json!({}))?,
        )
        .await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{uri}");
        let (status, _, _) = send(
            &identity,
            scim_send(Method::DELETE, &uri, bearer, &json!({}))?,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
    Ok(())
}
