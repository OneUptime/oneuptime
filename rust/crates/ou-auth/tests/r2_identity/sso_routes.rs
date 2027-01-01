//! The single sign-on routes' own early answers, which the end-to-end
//! suite pins on every stack (`E2E/Tests/Helpers/SsoRoutes.ts`): each
//! request below ends on an answer its route gives before anything is
//! stored or anyone signed in, read from Node's route code. The suite sends
//! each under `/identity` too, which the ingress serves as `/api/identity`.

use crate::common::{saml_provider, App, Idp, TestResult, HOST, PROJECT};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::oidc::MobileSsoHandOff;
use ou_auth::router::{
    OidcProviderConfig, PrivateResourceConfig, PrivateResourceKind, SamlProviderConfig,
};
use ou_auth::saml::{SamlServiceProvider, SAML_PROTOCOL_NS};
use ou_auth::HttpProtocol;
use ou_runtime::testing::OtherWork;
use serde_json::{json, Value};
use uuid::Uuid;

/// IDs no stack has (`NONEXISTENT_*_ID`): well-formed, so each route looks
/// them up rather than refusing their form.
const NO_PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const NO_PROVIDER: &str = "00000000-0000-4000-8000-000000000002";
const NO_STATUS_PAGE: &str = "00000000-0000-4000-8000-000000000003";

/// What a probe is answered (`SsoRouteAnswer`).
enum Answer {
    /// `400 { message }`, exactly: the route turned the request away itself.
    Refused(&'static str),
    /// `302` to the mobile app's deep link, with this error and these words.
    ToTheApp(&'static str, &'static str),
}

/// One request (`SsoRouteProbe`).
struct Probe {
    method: Method,
    path: String,
    /// The form it posts, if it posts one.
    form: Option<String>,
    answer: Answer,
}

fn get(path: String, answer: Answer) -> Probe {
    Probe {
        method: Method::GET,
        path,
        form: None,
        answer,
    }
}

fn post(path: String, form: Option<String>, answer: Answer) -> Probe {
    Probe {
        method: Method::POST,
        path,
        form,
        answer,
    }
}

/// A well-formed SAML response no provider signed (`UNSIGNED_SAML_RESPONSE`).
fn unsigned_saml_response() -> String {
    STANDARD.encode("<samlp:Response/>")
}

/// A form posting `saml_response`.
fn saml_form(saml_response: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("SAMLResponse", saml_response)
        .finish()
}

/// `SSO_ROUTE_PROBES`, as far as the routes here answer them.
fn probes() -> Vec<Probe> {
    use Answer::{Refused, ToTheApp};
    vec![
        // A SAML provider's ACS URL with no response, by POST and by GET.
        post(
            format!("/idp-login/{NO_PROJECT}/{NO_PROVIDER}"),
            None,
            Refused("SAMLResponse not found"),
        ),
        get(
            format!("/idp-login/{NO_PROJECT}/{NO_PROVIDER}"),
            Refused("SAMLResponse not found"),
        ),
        post(
            format!("/global-idp-login/{NO_PROVIDER}"),
            None,
            Refused("SAMLResponse not found"),
        ),
        // A sign-in the mobile app started ends on the app's deep link.
        get(
            format!("/global-idp-login/{NO_PROVIDER}?RelayState=mobile"),
            ToTheApp(
                "sso_failed",
                "Your identity provider did not return a sign-in response. Please try again.",
            ),
        ),
        post(
            format!("/status-page-idp-login/{NO_STATUS_PAGE}/{NO_PROVIDER}"),
            Some(saml_form(&unsigned_saml_response())),
            Refused("SSO Config not found"),
        ),
        get(
            format!("/sso/{NO_PROJECT}/{NO_PROVIDER}"),
            Refused("SSO Config not found"),
        ),
        // The mobile app opens the same start: the provider is looked up first.
        get(
            format!("/sso/{NO_PROJECT}/{NO_PROVIDER}?mobile=true"),
            Refused("SSO Config not found"),
        ),
        get(
            format!("/oidc/{NO_PROJECT}/{NO_PROVIDER}"),
            Refused("OIDC Config not found"),
        ),
        get(
            format!("/global-sso/{NO_PROVIDER}"),
            Refused("Global SSO Config not found"),
        ),
        get(
            format!("/global-oidc/{NO_PROVIDER}"),
            Refused("Global OIDC Config not found"),
        ),
        get(
            format!("/status-page-sso/{NO_STATUS_PAGE}/{NO_PROVIDER}"),
            Refused("SSO Config not found"),
        ),
        get(
            format!("/status-page-oidc/{NO_STATUS_PAGE}/{NO_PROVIDER}"),
            Refused("OIDC Config not found"),
        ),
    ]
}

/// What `app` answers `probe`.
async fn send(
    app: &App,
    probe: &Probe,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(probe.method.clone())
        .uri(format!("/api/identity{}", probe.path))
        .header(header::HOST, HOST);
    let request = match &probe.form {
        Some(form) => request
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.clone()))?,
        None => request.body(Body::empty())?,
    };
    app.send(request).await
}

/// The error and its words a deep link to the mobile app carries.
fn to_the_app(location: &str) -> Result<(String, String), Box<dyn std::error::Error>> {
    let link = url::Url::parse(location)?;
    let read = |name: &str| {
        link.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default()
    };
    let deep_link = format!(
        "{}://{}{}",
        link.scheme(),
        link.host_str().unwrap_or_default(),
        link.path()
    );
    assert_eq!(deep_link, "oneuptime://sso-callback");
    Ok((read("error"), read("errorDescription")))
}

/// The JSON `bytes` hold.
fn json_of(bytes: &[u8]) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(bytes)?)
}

/// Every probe gets its one answer.
async fn every_route_gives_its_own_early_answer() -> TestResult {
    let app = App::cloud()?;
    for probe in probes() {
        let (status, headers, body) = send(&app, &probe).await?;
        let sent = format!("{} {}", probe.method, probe.path);
        match probe.answer {
            Answer::Refused(message) => {
                let answer = (status, json_of(&body)?);
                let refused = (StatusCode::BAD_REQUEST, json!({ "message": message }));
                assert_eq!(answer, refused, "{sent}");
            }
            Answer::ToTheApp(error, description) => {
                assert_eq!(status, StatusCode::FOUND, "{sent}");
                let location = headers.get(header::LOCATION).ok_or("no Location")?;
                let told = to_the_app(location.to_str()?)?;
                assert_eq!(told, (error.to_string(), description.to_string()), "{sent}");
            }
        }
    }
    Ok(())
}

const STATUS_PAGE: &str = "8e9f0a1b-2c3d-4e4f-8a5b-6c7d8e9f0a1b";

/// The six starts that look a provider up.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    ProjectSaml,
    GlobalSaml,
    StatusPageSaml,
    ProjectOidc,
    GlobalOidc,
    StatusPageOidc,
}

const STARTS: [Start; 6] = [
    Start::ProjectSaml,
    Start::GlobalSaml,
    Start::StatusPageSaml,
    Start::ProjectOidc,
    Start::GlobalOidc,
    Start::StatusPageOidc,
];

impl Start {
    /// Where the start of provider `id` is.
    fn path(self, id: &str) -> String {
        match self {
            Self::ProjectSaml => format!("/api/identity/sso/{PROJECT}/{id}"),
            Self::GlobalSaml => format!("/api/identity/global-sso/{id}"),
            Self::StatusPageSaml => format!("/api/identity/status-page-sso/{STATUS_PAGE}/{id}"),
            Self::ProjectOidc => format!("/api/identity/oidc/{PROJECT}/{id}"),
            Self::GlobalOidc => format!("/api/identity/global-oidc/{id}"),
            Self::StatusPageOidc => format!("/api/identity/status-page-oidc/{STATUS_PAGE}/{id}"),
        }
    }

    /// Whose provider it starts: its project, its status page or none.
    fn owner(self) -> Option<&'static str> {
        match self {
            Self::GlobalSaml | Self::GlobalOidc => None,
            Self::StatusPageSaml | Self::StatusPageOidc => Some(STATUS_PAGE),
            Self::ProjectSaml | Self::ProjectOidc => Some(PROJECT),
        }
    }

    /// What it answers when there is no such provider.
    fn not_found(self) -> &'static str {
        match self {
            Self::ProjectSaml | Self::StatusPageSaml => "SSO Config not found",
            Self::GlobalSaml => "Global SSO Config not found",
            Self::ProjectOidc | Self::StatusPageOidc => "OIDC Config not found",
            Self::GlobalOidc => "Global OIDC Config not found",
        }
    }

    /// The certificate a seeded SAML provider checks its responses with.
    fn certificate(self) -> String {
        format!("certificate of {}", self.not_found())
    }

    /// Seeds provider `id` of `owner`, set up but for what `unset` names.
    fn seed(self, app: &App, id: &str, owner: Option<&str>, unset: &[&str]) {
        let owner_id = owner.map(str::to_string);
        let is_enabled = !unset.contains(&"isEnabled");
        let keep = |field: &str, value: &str| match unset.contains(&field) {
            true => String::new(),
            false => value.to_string(),
        };
        let idp = "https://idp.example.com";
        if matches!(
            self,
            Self::ProjectSaml | Self::GlobalSaml | Self::StatusPageSaml
        ) {
            app.store.seed_saml_provider(SamlProviderConfig {
                id: id.to_string(),
                owner_id,
                name: "IdP".to_string(),
                description: String::new(),
                is_enabled,
                sign_on_url: keep("signOnURL", &format!("{idp}/sso")),
                sign_out_url: None,
                sign_out_of_identity_provider: false,
                issuer_url: keep("issuerURL", idp),
                public_certificate_pem: keep("certificate", &self.certificate()),
                signature_method: None,
                digest_method: None,
                default_team_ids: vec![],
                disable_sign_up_with_sso: false,
                global_attachments: vec![],
            });
        } else {
            app.store.seed_oidc_provider(OidcProviderConfig {
                id: id.to_string(),
                owner_id,
                name: "IdP".to_string(),
                description: String::new(),
                is_enabled,
                discovery_url: keep(
                    "discoveryURL",
                    &format!("{idp}/.well-known/openid-configuration"),
                ),
                issuer_url: idp.to_string(),
                authorization_endpoint: format!("{idp}/authorize"),
                client_id: keep("clientId", "client-1"),
                client_secret: keep("clientSecret", "client-secret"),
                scopes: "openid email".to_string(),
                email_claim: "email".to_string(),
                default_team_ids: vec![],
                disable_sign_up_with_sso: false,
                global_attachments: vec![],
                sign_out_of_identity_provider: false,
            });
        }
    }
}

/// An app with `STATUS_PAGE`, a status page of `PROJECT`.
fn app_with_status_page() -> Result<App, Box<dyn std::error::Error>> {
    let app = App::new()?;
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: STATUS_PAGE.to_string(),
        project_id: PROJECT.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: String::new(),
        name: "Status".to_string(),
        allow_magic_link_sign_in: false,
    });
    Ok(app)
}

/// What a `GET` of `path` is answered: its status, and its JSON or where
/// it sends the browser.
async fn start(app: &App, path: &str) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, HOST)
        .body(Body::empty())?;
    let (status, headers, body) = app.send(request).await?;
    if status.is_redirection() {
        let location = headers.get(header::LOCATION).ok_or("no Location")?;
        return Ok((status, json!(location.to_str()?)));
    }
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/html"))
    {
        return Ok((status, json!(String::from_utf8_lossy(&body))));
    }
    Ok((status, json_of(&body)?))
}

fn refused(message: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "message": message }))
}

/// A provider that is turned off is not there (`isEnabled: true`), and a
/// provider of another owner neither: a project's is no server-wide one,
/// and the reverse.
async fn a_provider_that_is_off_or_anothers_is_not_found() -> TestResult {
    let app = app_with_status_page()?;
    for kind in STARTS {
        let owner = kind.owner();
        let not_found = refused(kind.not_found());
        let off = Uuid::new_v4().to_string();
        kind.seed(&app, &off, owner, &["isEnabled"]);
        assert_eq!(start(&app, &kind.path(&off)).await?, not_found);
        let anothers = Uuid::new_v4().to_string();
        let other = if owner.is_none() { Some(PROJECT) } else { None };
        kind.seed(&app, &anothers, other, &[]);
        assert_eq!(start(&app, &kind.path(&anothers)).await?, not_found);
        let on = Uuid::new_v4().to_string();
        kind.seed(&app, &on, owner, &[]);
        let (status, _) = start(&app, &kind.path(&on)).await?;
        assert!(status.is_redirection(), "{}: {status}", kind.path(&on));
    }
    Ok(())
}

/// A dashboard's or a form's provider that is turned off is one it does
/// not have, as Node's starts look a provider up only among those on
/// (`isEnabled: true` in `DashboardSSO.ts`, `FormSSO.ts`, `DashboardOIDC.ts`
/// and `FormOIDC.ts`): its start answers as the start of none does.
async fn a_dashboards_or_forms_provider_that_is_off_is_not_there() -> TestResult {
    let app = App::new()?;
    for (kind, starts) in [
        (
            PrivateResourceKind::Dashboard,
            [
                ("dashboard-sso", Start::StatusPageSaml),
                ("dashboard-oidc", Start::StatusPageOidc),
            ],
        ),
        (
            PrivateResourceKind::Form,
            [
                ("form-sso", Start::StatusPageSaml),
                ("form-oidc", Start::StatusPageOidc),
            ],
        ),
    ] {
        let resource = Uuid::new_v4().to_string();
        app.store.seed_private_resource(PrivateResourceConfig {
            kind,
            resource_id: resource.clone(),
            project_id: PROJECT.to_string(),
            require_sign_in: true,
            allow_password_sign_in: true,
            public_url: String::new(),
            name: "Private".to_string(),
            allow_magic_link_sign_in: false,
        });
        for (route, provider) in starts {
            let path = |id: &str| format!("/api/identity/{route}/{resource}/{id}");
            let (off, on) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
            provider.seed(&app, &off, Some(&resource), &["isEnabled"]);
            provider.seed(&app, &on, Some(&resource), &[]);
            let none = start(&app, &path(NO_PROVIDER)).await?;
            assert_eq!(start(&app, &path(&off)).await?, none, "{route}");
            let (status, _) = start(&app, &path(&on)).await?;
            assert!(status.is_redirection(), "{route}: {status}");
        }
    }
    Ok(())
}

/// What each start needs of its provider before it sends anyone to it, in
/// Node's order and words.
async fn a_provider_missing_what_its_start_needs_sends_nobody_on() -> TestResult {
    let app = app_with_status_page()?;
    for kind in STARTS {
        let owner = kind.owner();
        let is_saml = matches!(
            kind,
            Start::ProjectSaml | Start::GlobalSaml | Start::StatusPageSaml
        );
        let steps: &[(&[&str], &str)] = if is_saml {
            &[
                (&["signOnURL", "issuerURL"], "Sign On URL not found"),
                (&["issuerURL"], "Issuer not found"),
            ]
        } else {
            &[
                (
                    &["discoveryURL", "clientSecret"],
                    "Discovery URL not configured",
                ),
                (&["clientSecret"], "OIDC client credentials not configured"),
                (&["clientId"], "OIDC client credentials not configured"),
            ]
        };
        for (unset, refusal) in steps {
            let id = Uuid::new_v4().to_string();
            kind.seed(&app, &id, owner, unset);
            let answer = start(&app, &kind.path(&id)).await?;
            // A status page's SAML start sends the person on without an Issuer.
            if kind == Start::StatusPageSaml && unset == &["issuerURL"] {
                assert!(answer.0.is_redirection(), "{answer:?}");
            } else {
                assert_eq!(answer, refused(refusal), "{}", kind.path(&id));
            }
        }
    }
    Ok(())
}

/// A Sign In Again through a provider since gone goes to the sign-in page
/// (`SignInAgain.sendToSignInPage`); a status page's start has no Sign In
/// Again.
async fn sign_in_again_through_a_provider_since_gone_goes_to_the_sign_in_page() -> TestResult {
    let app = app_with_status_page()?;
    let sign_in_page = (
        StatusCode::FOUND,
        json!(format!("https://{HOST}/accounts/login")),
    );
    for kind in STARTS {
        let gone = format!("{}?reauthenticate=true", kind.path(NO_PROVIDER));
        let answer = start(&app, &gone).await?;
        if kind.owner() == Some(STATUS_PAGE) {
            assert_eq!(answer, refused(kind.not_found()), "{gone}");
        } else {
            assert_eq!(answer, sign_in_page, "{gone}");
        }
    }
    Ok(())
}

/// The three ACS URLs a SAML provider sends a person back to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Acs {
    Project,
    Global,
    StatusPage,
}

impl Acs {
    /// Where provider `id`'s responses are posted.
    fn path(self, id: &str) -> String {
        match self {
            Self::Project => format!("/api/identity/idp-login/{PROJECT}/{id}"),
            Self::Global => format!("/api/identity/global-idp-login/{id}"),
            Self::StatusPage => {
                format!("/api/identity/status-page-idp-login/{STATUS_PAGE}/{id}")
            }
        }
    }

    /// The start of the same provider, which seeds it.
    fn start(self) -> Start {
        match self {
            Self::Project => Start::ProjectSaml,
            Self::Global => Start::GlobalSaml,
            Self::StatusPage => Start::StatusPageSaml,
        }
    }
}

/// What a POST of `form` to `path`, with `cookie`, is answered: its status,
/// and its JSON or where it sends the browser.
async fn post_form(
    app: &App,
    path: &str,
    form: &str,
    cookie: Option<&str>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let (status, headers, body) = app
        .send(request.body(Body::from(form.to_string()))?)
        .await?;
    if status.is_redirection() {
        let location = headers.get(header::LOCATION).ok_or("no Location")?;
        return Ok((status, json!(location.to_str()?)));
    }
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/html"))
    {
        return Ok((status, json!(String::from_utf8_lossy(&body))));
    }
    Ok((status, json_of(&body)?))
}

/// A SAML response is read in Node's order (`SSO.ts`, `GlobalSSO.ts`,
/// `StatusPageSSO.ts`): the response, then the provider - on, and its
/// owner's - then what checking a response needs: its Issuer URL, its Sign
/// On URL but for the server's own, and its certificate. Only then is the
/// response itself checked.
async fn a_saml_response_is_checked_in_nodes_order() -> TestResult {
    let app = app_with_status_page()?;
    let form = saml_form(&unsigned_saml_response());
    for acs in [Acs::Project, Acs::Global, Acs::StatusPage] {
        let kind = acs.start();
        let owner = kind.owner();
        let path = acs.path(NO_PROVIDER);
        let answer = post_form(&app, &path, "RelayState=x", None).await?;
        assert_eq!(answer, refused("SAMLResponse not found"), "{path}");

        let off = Uuid::new_v4().to_string();
        kind.seed(&app, &off, owner, &["isEnabled"]);
        let answer = post_form(&app, &acs.path(&off), &form, None).await?;
        assert_eq!(answer, refused(kind.not_found()), "{acs:?}");
        let anothers = Uuid::new_v4().to_string();
        let other = if owner.is_none() { Some(PROJECT) } else { None };
        kind.seed(&app, &anothers, other, &[]);
        let answer = post_form(&app, &acs.path(&anothers), &form, None).await?;
        assert_eq!(answer, refused(kind.not_found()), "{acs:?}");

        let steps: &[(&[&str], &str)] = if acs == Acs::Global {
            &[
                (
                    &["issuerURL", "signOnURL", "certificate"],
                    "Issuer URL not found",
                ),
                (
                    &["signOnURL", "certificate"],
                    "Public Certificate not found",
                ),
            ]
        } else {
            &[
                (
                    &["issuerURL", "signOnURL", "certificate"],
                    "Issuer URL not found",
                ),
                (&["signOnURL", "certificate"], "Sign on URL not found"),
                (&["certificate"], "Public Certificate not found"),
            ]
        };
        for (unset, refusal) in steps {
            let id = Uuid::new_v4().to_string();
            kind.seed(&app, &id, owner, unset);
            let answer = post_form(&app, &acs.path(&id), &form, None).await?;
            assert_eq!(answer, refused(refusal), "{acs:?} {unset:?}");
        }

        // Set up, the provider has the response checked: one nobody signed
        // is refused by that check.
        let id = Uuid::new_v4().to_string();
        kind.seed(&app, &id, owner, &[]);
        let (status, answer) = post_form(&app, &acs.path(&id), &form, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{acs:?}");
        let said = answer["message"].as_str().unwrap_or_default();
        assert!(!said.is_empty() && !said.contains("not found"), "{answer}");
    }

    // An ACS URL reads its response from the posted form alone.
    let unsigned = unsigned_saml_response();
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    let query = query.append_pair("SAMLResponse", &unsigned).finish();
    for path in [
        format!("/api/identity/idp-login/{PROJECT}/{NO_PROVIDER}?{query}"),
        format!("/api/identity/global-idp-login/{NO_PROVIDER}?{query}"),
    ] {
        assert_eq!(start(&app, &path).await?, refused("SAMLResponse not found"));
    }
    Ok(())
}

/// The error and its words a global SAML sign-in the mobile app started is
/// sent back to the app with, by where it stopped (`GlobalSSO.ts`).
fn told_the_app(
    answer: &(StatusCode, Value),
) -> Result<(String, String), Box<dyn std::error::Error>> {
    assert_eq!(answer.0, StatusCode::FOUND, "{answer:?}");
    to_the_app(answer.1.as_str().ok_or("no Location")?)
}

/// A global SAML sign-in the mobile app started ends on the app's deep
/// link wherever it stops before anyone is signed in - the app's browser
/// has no page to show a refusal on. It is the app's when the address says
/// `mobile=true`, its RelayState is `mobile` or `mobile:<flow>`, or the
/// browser has the start's intent cookie, `true` or a flow's ID.
async fn a_mobile_global_saml_sign_in_that_stops_goes_back_to_the_app() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    let kind = Start::GlobalSaml;
    let form = saml_form(&unsigned_saml_response());
    let mobile = |id: &str| format!("{}?mobile=true", Acs::Global.path(id));
    let pair = |error: &str, words: &str| (error.to_string(), words.to_string());

    let off = Uuid::new_v4().to_string();
    kind.seed(&app, &off, None, &["isEnabled"]);
    let answer = post_form(&app, &mobile(&off), &form, None).await?;
    let unavailable = pair(
        "provider_unavailable",
        "This SSO provider is no longer available. Please contact your administrator.",
    );
    assert_eq!(told_the_app(&answer)?, unavailable);

    let no_issuer = Uuid::new_v4().to_string();
    kind.seed(&app, &no_issuer, None, &["issuerURL"]);
    let answer = post_form(&app, &mobile(&no_issuer), &form, None).await?;
    let misconfigured = pair(
        "provider_misconfigured",
        "This SSO provider is missing its issuer URL. Please contact your administrator.",
    );
    assert_eq!(told_the_app(&answer)?, misconfigured);

    let no_certificate = Uuid::new_v4().to_string();
    kind.seed(&app, &no_certificate, None, &["certificate"]);
    let answer = post_form(&app, &mobile(&no_certificate), &form, None).await?;
    let misconfigured = pair(
        "provider_misconfigured",
        "This SSO provider is missing its certificate. Please contact your administrator.",
    );
    assert_eq!(told_the_app(&answer)?, misconfigured);

    // A response nobody signed, or one another identity provider made.
    let id = Uuid::new_v4().to_string();
    let mut provider = saml_provider(&id, &idp, &[]);
    provider.owner_id = None;
    app.store.seed_saml_provider(provider);
    let unverified = pair(
        "invalid_assertion",
        "We could not verify the response from your identity provider. Please try again.",
    );
    let answer = post_form(&app, &mobile(&id), &form, None).await?;
    assert_eq!(told_the_app(&answer)?, unverified);
    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &id);
    let elsewhere = idp.response_from(&sp, "ada@example.com", "https://elsewhere.example.com")?;
    let answer = post_form(
        &app,
        &mobile(&id),
        &saml_form(&STANDARD.encode(elsewhere)),
        None,
    )
    .await?;
    let unexpected = pair(
        "issuer_mismatch",
        "The response came from an unexpected identity provider. Please contact your administrator.",
    );
    assert_eq!(told_the_app(&answer)?, unexpected);

    // A response used once already is refused in its own words.
    let response = saml_form(&STANDARD.encode(idp.response(&sp, "ada@example.com")?));
    post_form(&app, &Acs::Global.path(&id), &response, None).await?;
    let answer = post_form(&app, &mobile(&id), &response, None).await?;
    let used = pair(
        "invalid_assertion",
        "SAML response was already used. Sign in again.",
    );
    assert_eq!(told_the_app(&answer)?, used);

    // What marks a sign-in as the app's, and what does not.
    let cookie = |value: &str| format!("{}={value}", MobileSsoHandOff::intent_cookie_name(&off));
    let flow = "f".repeat(43);
    let path = Acs::Global.path(&off);
    for (form, cookie) in [
        (format!("{form}&RelayState=mobile"), None),
        (format!("{form}&RelayState=mobile%3A{flow}"), None),
        (form.clone(), Some(cookie("true"))),
        (form.clone(), Some(cookie(&flow))),
    ] {
        let answer = post_form(&app, &path, &form, cookie.as_deref()).await?;
        assert_eq!(told_the_app(&answer)?, unavailable, "{form} {cookie:?}");
    }
    for cookie in [cookie("false"), cookie(&"f".repeat(42))] {
        let answer = post_form(&app, &path, &form, Some(&cookie)).await?;
        assert_eq!(answer, refused("Global SSO Config not found"), "{cookie}");
    }
    Ok(())
}

/// Replaying the same SAML response across alternate UUID spellings of the provider ID (for
/// example, non-hyphenated vs canonical hyphenated UUID) must be rejected by the same one-time-use
/// guard on both Global SSO and Project SSO ACS routes (`ebacc47a761`, #21239).
async fn a_saml_response_cannot_be_replayed_under_another_uuid_spelling_of_its_provider(
) -> TestResult {
    let app = app_with_status_page()?;
    let idp = Idp::new()?;
    let server = format!("https://{HOST}");

    // 1. Global SSO: claim via non-hyphenated UUID, then replay via canonical hyphenated UUID.
    let global_uuid = Uuid::new_v4();
    let global_id = global_uuid.to_string();
    let global_simple = global_uuid.simple().to_string();
    let mut global_provider = saml_provider(&global_id, &idp, &[]);
    global_provider.owner_id = None;
    app.store.seed_saml_provider(global_provider);
    let global_canonical_url = format!("{server}/identity/global-idp-login/{global_id}");
    let global_simple_url = format!("{server}/identity/global-idp-login/{global_simple}");
    let global_xml = idp.response_for_recipients(
        &[&global_canonical_url, &global_simple_url],
        &server,
        "ada@example.com",
    )?;
    let global_form = saml_form(&STANDARD.encode(global_xml));

    let (first_status, first_body) =
        post_form(&app, &Acs::Global.path(&global_simple), &global_form, None).await?;
    assert_ne!(
        first_status,
        StatusCode::BAD_REQUEST,
        "first Global SSO sign-in via non-hyphenated provider UUID should succeed: {first_body}"
    );
    let replay_answer = post_form(&app, &Acs::Global.path(&global_id), &global_form, None).await?;
    assert_eq!(
        replay_answer,
        refused("SAML response was already used. Sign in again.")
    );

    // 2. Project SSO: claim via non-hyphenated UUID, then replay via canonical hyphenated UUID.
    let proj_sso_uuid = Uuid::new_v4();
    let proj_sso_id = proj_sso_uuid.to_string();
    let proj_sso_simple = proj_sso_uuid.simple().to_string();
    let proj_provider = saml_provider(&proj_sso_id, &idp, &[]);
    app.store.seed_saml_provider(proj_provider);
    let proj_canonical_url = format!("{server}/identity/idp-login/{PROJECT}/{proj_sso_id}");
    let proj_simple_url = format!("{server}/identity/idp-login/{PROJECT}/{proj_sso_simple}");
    let proj_xml = idp.response_for_recipients(
        &[&proj_canonical_url, &proj_simple_url],
        &server,
        "ada@example.com",
    )?;
    let proj_form = saml_form(&STANDARD.encode(proj_xml));

    let (first_proj_status, first_proj_body) =
        post_form(&app, &Acs::Project.path(&proj_sso_simple), &proj_form, None).await?;
    assert_ne!(
        first_proj_status,
        StatusCode::BAD_REQUEST,
        "first Project SSO sign-in via non-hyphenated provider UUID should succeed: {first_proj_body}"
    );
    let proj_replay = post_form(&app, &Acs::Project.path(&proj_sso_id), &proj_form, None).await?;
    assert_eq!(
        proj_replay,
        refused("SAML response was already used. Sign in again.")
    );
    Ok(())
}

/// A response that nobody signed costs what it is long, on each of the five routes that take one
/// from anybody: what it names once is held once, whatever it names it for.
#[cfg(target_os = "linux")]
async fn a_response_nobody_signed_takes_little_memory() -> TestResult {
    let app = App::new()?;
    let places = app.seed_saml_of_every_kind(&Idp::new()?);
    let namespaces: String = (0..60)
        .map(|n| format!(" xmlns:n{n}=\"urn:{n:0>996}\""))
        .collect();
    let response = |children: usize| {
        let children = "<a/>".repeat(children);
        saml_form(&STANDARD.encode(format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}"{namespaces}>{children}</samlp:Response>"#
        )))
    };
    let (small, large) = (response(1), response(2_000));
    let mut took = Vec::new();
    for place in places {
        // What a first request takes by itself is taken now.
        post_form(&app, &place.acs, &small, None).await?;
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        let (status, answer) = post_form(&app, &place.acs, &large, None).await?;
        took.push(ou_testkit::most_memory_kb()? - before);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}: {answer}", place.acs);
    }
    assert!(took.iter().all(|kb| *kb < 20_000), "{took:?} kB");
    Ok(())
}

/// A long response is checked out of the way of what else waits for the same thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_long_response_holds_nobody_up() -> TestResult {
    let went_on = tokio::spawn(async {
        let app = App::new().map_err(|error| error.to_string())?;
        let idp = Idp::new().map_err(|error| error.to_string())?;
        let children = "<a>of no interest</a>".repeat(5_000);
        let form = saml_form(&STANDARD.encode(format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}">{children}</samlp:Response>"#
        )));
        let others = OtherWork::begin();
        let mut went_on = Vec::new();
        for place in app.seed_saml_of_every_kind(&idp) {
            let post = || post_form(&app, &place.acs, &form, None);
            went_on.push(others.goes_on_during(post).await);
        }
        Ok::<_, String>(went_on)
    });
    assert_eq!(went_on.await??, [true; 5]);
    Ok(())
}

#[cfg(target_os = "linux")]
ou_auth::twin_tests!(a_response_nobody_signed_takes_little_memory);

ou_auth::twin_tests!(
    every_route_gives_its_own_early_answer,
    a_provider_that_is_off_or_anothers_is_not_found,
    a_dashboards_or_forms_provider_that_is_off_is_not_there,
    a_provider_missing_what_its_start_needs_sends_nobody_on,
    sign_in_again_through_a_provider_since_gone_goes_to_the_sign_in_page,
    a_saml_response_is_checked_in_nodes_order,
    a_mobile_global_saml_sign_in_that_stops_goes_back_to_the_app,
    a_saml_response_cannot_be_replayed_under_another_uuid_spelling_of_its_provider,
);
