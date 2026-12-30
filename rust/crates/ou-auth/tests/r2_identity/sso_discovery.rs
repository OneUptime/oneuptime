//! Sign in with SSO's lists, as Node answers them: a discovery by email
//! offers the enabled providers of each project that proved it owns the
//! address's domain and named it for them (`SSO.ts`, `OIDC.ts`,
//! `ProjectSsoDiscovery`), and the server's own providers are listed
//! whatever the address (`GlobalSSO.ts`, `GlobalOIDC.ts`). Each is answered
//! in Node's list envelope (`sendJsonArrayResponse`).

use crate::common::{App, TestResult, HOST};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use ou_auth::router::{OidcProviderConfig, SamlProviderConfig, SsoDomainRecord};
use serde_json::{json, Value};

const ACME: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const RIVAL: &str = "2b3c4d5e-6f7a-4b8c-9d0e-1f2a3b4c5d6e";
const UNPROVEN: &str = "3c4d5e6f-7a8b-4c9d-8e1f-2a3b4c5d6e7f";

/// A SAML provider `id` of `owner` named `name`.
fn saml(id: &str, owner: Option<&str>, name: &str, is_enabled: bool) -> SamlProviderConfig {
    SamlProviderConfig {
        id: id.to_string(),
        owner_id: owner.map(str::to_string),
        name: name.to_string(),
        description: format!("{name}, described"),
        is_enabled,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: String::new(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

/// An OIDC provider `id` of `owner` named `name`.
fn oidc(id: &str, owner: Option<&str>, name: &str, is_enabled: bool) -> OidcProviderConfig {
    OidcProviderConfig {
        id: id.to_string(),
        owner_id: owner.map(str::to_string),
        name: name.to_string(),
        description: format!("{name}, described"),
        is_enabled,
        discovery_url: "https://idp.example.com/.well-known/openid-configuration".to_string(),
        issuer_url: "https://idp.example.com".to_string(),
        authorization_endpoint: "https://idp.example.com/authorize".to_string(),
        client_id: "client-1".to_string(),
        client_secret: "client-secret".to_string(),
        scopes: "openid email".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        sign_out_of_identity_provider: false,
        global_attachments: vec![],
    }
}

fn domain(
    project: &str,
    name: &str,
    is_verified: bool,
    saml: &[&str],
    oidc: &[&str],
) -> SsoDomainRecord {
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect();
    SsoDomainRecord {
        project_id: project.to_string(),
        domain: name.to_string(),
        is_verified,
        saml_provider_ids: ids(saml),
        oidc_provider_ids: ids(oidc),
    }
}

/// What `app` answers a `GET` of `uri`: its status and its JSON.
async fn list(app: &App, uri: &str) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/identity{uri}"))
        .header(header::HOST, HOST)
        .body(Body::empty())?;
    let (status, _, body) = app.send(request).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

/// Node's list envelope of `data`, `skip` and `limit` unasked.
fn listed(data: Value) -> Value {
    let count = data.as_array().map_or(0, Vec::len);
    json!({ "data": data, "count": count, "skip": 0, "limit": 10 })
}

/// A discovery asks for an address, and refuses what is not one in the
/// words Node's `Email` throws, repeating as much of it as Node's do.
async fn a_discovery_asks_for_an_address_and_refuses_what_is_not_one() -> TestResult {
    let app = App::new()?;
    for route in ["/service-provider-login", "/service-provider-login-oidc"] {
        for asked in [route.to_string(), format!("{route}?email=")] {
            let required = json!({ "message": "Email is required" });
            assert_eq!(
                list(&app, &asked).await?,
                (StatusCode::BAD_REQUEST, required)
            );
        }
        let astral = format!("a{}", "\u{1f600}".repeat(50));
        for (email, refused) in [
            (" Not An Address ".to_string(), "not an address".to_string()),
            ("x".repeat(100), format!("{}…", "x".repeat(80))),
            // One fewer than 80 rather than half a character.
            (astral.clone(), format!("a{}…", "\u{1f600}".repeat(39))),
        ] {
            let error = format!("Email {refused} is not in valid format.");
            let encoded: String = url::form_urlencoded::byte_serialize(email.as_bytes()).collect();
            let answer = list(&app, &format!("{route}?email={encoded}")).await?;
            assert_eq!(
                answer,
                (StatusCode::BAD_REQUEST, json!({ "error": error })),
                "{email}"
            );
        }
    }
    Ok(())
}

/// A discovery offers the enabled providers each project named for a
/// domain it proved it owns, by the domain's name whatever its case, the
/// projects in the order they proved it; an address whose domain is not a
/// domain name is offered none.
async fn a_discovery_offers_what_projects_that_proved_the_domain_named_for_it() -> TestResult {
    let app = App::new()?;
    let ids: Vec<String> = (1..=7)
        .map(|n| format!("{n}0000000-0000-4000-8000-00000000000{n}"))
        .collect();
    let id = |n: usize| ids[n - 1].as_str();
    app.store.name_project(ACME, "Acme");
    app.store.name_project(RIVAL, "Rival");
    app.store
        .seed_saml_provider(saml(id(1), Some(ACME), "Acme Okta", true));
    app.store
        .seed_saml_provider(saml(id(2), Some(ACME), "Acme Old", false));
    app.store
        .seed_saml_provider(saml(id(3), Some(ACME), "Acme Elsewhere", true));
    app.store
        .seed_saml_provider(saml(id(4), Some(RIVAL), "Rival Entra", true));
    app.store
        .seed_saml_provider(saml(id(5), Some(UNPROVEN), "Unproven", true));
    app.store
        .seed_oidc_provider(oidc(id(6), Some(ACME), "Acme OIDC", true));
    app.store
        .seed_saml_provider(saml(id(7), None, "Server's own", true));
    app.store
        .seed_sso_domain(domain(ACME, "example.com", true, &[id(1), id(2)], &[id(6)]));
    app.store
        .seed_sso_domain(domain(ACME, "elsewhere.com", true, &[id(3)], &[]));
    app.store
        .seed_sso_domain(domain(RIVAL, "EXAMPLE.com", true, &[id(4)], &[]));
    app.store
        .seed_sso_domain(domain(UNPROVEN, "example.com", false, &[id(5)], &[]));

    let offered = |n: usize, project: &str, project_name: &str, name: &str| {
        json!({
            "_id": id(n),
            "project": { "name": project_name },
            "projectId": { "_type": "ObjectID", "value": project },
            "name": name,
            "description": format!("{name}, described"),
        })
    };
    let saml_offered = json!([
        offered(1, ACME, "Acme", "Acme Okta"),
        offered(4, RIVAL, "Rival", "Rival Entra"),
    ]);
    let answer = list(&app, "/service-provider-login?email=%20Ada@Example.COM%20").await?;
    assert_eq!(answer, (StatusCode::OK, listed(saml_offered)));
    let answer = list(&app, "/service-provider-login-oidc?email=ada@example.com").await?;
    let oidc_offered = json!([offered(6, ACME, "Acme", "Acme OIDC")]);
    assert_eq!(answer, (StatusCode::OK, listed(oidc_offered)));

    for email in [
        "ada@nowhere.com",
        "ada@example.c0m",
        "ada@%5B10.0.0.1%5D",
        "ada@%5Bipv6:2001:db8::1%5D",
    ] {
        let answer = list(&app, &format!("/service-provider-login?email={email}")).await?;
        assert_eq!(answer, (StatusCode::OK, listed(json!([]))), "{email}");
    }
    Ok(())
}

/// The list envelope says back the `skip` and `limit` asked, as `parseInt`
/// reads them and `JSON.stringify` writes them; a negative one is thrown by
/// Node's `PositiveNumber`.
async fn a_list_says_back_the_window_asked_as_node_reads_it() -> TestResult {
    let app = App::new()?;
    let route = "/global-sso/service-provider-login";
    for (query, skip, limit) in [
        ("skip=3&limit=abc", json!(3), Value::Null),
        ("skip=12px&limit=0x1A", json!(12), json!(26)),
        ("skip=&limit=", json!(0), json!(10)),
        ("skip=%20%2B7&limit=-0", json!(7), json!(0)),
    ] {
        let window = json!({ "data": [], "count": 0, "skip": skip, "limit": limit });
        assert_eq!(
            list(&app, &format!("{route}?{query}")).await?,
            (StatusCode::OK, window),
            "{query}"
        );
    }
    // A number past what a double holds exactly is the one it is rounded
    // to, once, a tie to the even one; Node's answers, as it wrote them.
    let tie = |leading: &str, trailing: &str| format!("0x{leading}8{}{trailing}", "0".repeat(30));
    for (limit, node) in [
        ("9007199254740993".to_string(), "9007199254740992"),
        ("99999999999999999999".to_string(), "100000000000000000000"),
        (
            "123456789012345678901234567890".to_string(),
            "1.2345678901234568e+29",
        ),
        ("0x1FFFFFFFFFFFFF1".to_string(), "144115188075855860"),
        ("0x20000000000001F".to_string(), "144115188075855900"),
        (format!("0x{}", "f".repeat(40)), "1.461501637330903e+48"),
        (
            tie(&format!("1{}", "0".repeat(13)), "1"),
            "1.5324955408658892e+54",
        ),
        (
            tie(&format!("1{}", "0".repeat(13)), "0"),
            "1.532495540865889e+54",
        ),
        (
            tie(&format!("1{}1", "0".repeat(12)), "0"),
            "1.5324955408658895e+54",
        ),
        ("9".repeat(400), "null"),
        ("0x".to_string(), "null"),
    ] {
        let node: Value = serde_json::from_str(node)?;
        let window = json!({ "data": [], "count": 0, "skip": 0, "limit": node });
        let answer = list(&app, &format!("{route}?limit={limit}")).await?;
        assert_eq!(answer, (StatusCode::OK, window), "{limit}");
    }
    for query in ["limit=-1", "skip=-2"] {
        let thrown = json!({ "error": "positiveNumber cannot be less than 0" });
        let answer = list(&app, &format!("{route}?{query}")).await?;
        assert_eq!(answer, (StatusCode::BAD_REQUEST, thrown), "{query}");
    }
    Ok(())
}

/// The server's own providers are listed whatever the address, the
/// enabled ones by ID, with their name and description only.
async fn the_servers_own_providers_are_listed_by_id() -> TestResult {
    let app = App::new()?;
    let id = |n: u8| format!("{n}{n}{n}{n}{n}{n}{n}{n}-0000-4000-8000-000000000000");
    for n in [3, 1, 2] {
        app.store
            .seed_saml_provider(saml(&id(n), None, &format!("SAML {n}"), true));
        app.store
            .seed_oidc_provider(oidc(&id(n), None, &format!("OIDC {n}"), true));
    }
    app.store
        .seed_saml_provider(saml(&id(4), None, "Off", false));
    app.store
        .seed_oidc_provider(oidc(&id(4), None, "Off", false));
    app.store
        .seed_saml_provider(saml(&id(5), Some(ACME), "Acme's", true));
    app.store
        .seed_oidc_provider(oidc(&id(5), Some(ACME), "Acme's", true));
    for (route, kind) in [
        ("/global-sso/service-provider-login", "SAML"),
        (
            "/global-oidc/service-provider-login?email=ada@example.com",
            "OIDC",
        ),
    ] {
        let offered: Vec<Value> = [1, 2, 3]
            .map(|n| {
                let name = format!("{kind} {n}");
                json!({ "_id": id(n), "name": name, "description": format!("{name}, described") })
            })
            .into();
        assert_eq!(
            list(&app, route).await?,
            (StatusCode::OK, listed(json!(offered))),
            "{route}"
        );
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_discovery_asks_for_an_address_and_refuses_what_is_not_one,
    a_discovery_offers_what_projects_that_proved_the_domain_named_for_it,
    a_list_says_back_the_window_asked_as_node_reads_it,
    the_servers_own_providers_are_listed_by_id,
);
