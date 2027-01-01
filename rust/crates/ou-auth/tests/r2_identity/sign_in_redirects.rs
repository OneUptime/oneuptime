//! Where a single sign-on sends the browser, and how: as Node's
//! `Response.redirect`, which is Express's `res.redirect`, answers - `302
//! Found` - to the address Node's routes build (`SSO.ts`, `GlobalSSO.ts`,
//! `StatusPageSSO.ts`, `DashboardSSO.ts`, `FormSSO.ts`).

use crate::common::{saml_provider, App, Idp, TestResult, HOST, PROJECT, PROVIDER};
use axum::http::{header, HeaderMap, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::router::{PrivateResourceConfig, PrivateResourceKind};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::HttpProtocol;
use uuid::Uuid;

/// A sign-in lands on the dashboard at the server's own address: the
/// project's, or for a global provider, which spans projects, the
/// dashboard's root. Before, it was a `303 See Other` to a path on
/// whichever host the request came in on.
async fn a_sign_in_lands_on_the_dashboard_at_the_servers_address() -> TestResult {
    let app = App::new()?;
    app.knows("ada@example.com").await?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let global = Uuid::new_v4().to_string();
    let mut global_provider = saml_provider(&global, &idp, &[]);
    global_provider.owner_id = None;
    app.store.seed_saml_provider(global_provider);

    for (acs, sp, dashboard) in [
        (
            format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"),
            SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER),
            format!("https://{HOST}/dashboard/{PROJECT}"),
        ),
        (
            format!("/api/identity/global-idp-login/{global}"),
            SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global),
            format!("https://{HOST}/dashboard"),
        ),
    ] {
        let response = STANDARD.encode(idp.response(&sp, "ada@example.com")?);
        let (status, headers, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
        assert_eq!(status, StatusCode::FOUND, "{acs}");
        assert_eq!(location(&headers)?, dashboard, "{acs}");
    }
    Ok(())
}

/// Where `headers` send the browser.
fn location(headers: &HeaderMap) -> Result<String, Box<dyn std::error::Error>> {
    let location = headers.get(header::LOCATION).ok_or("no Location")?;
    Ok(location.to_str()?.to_string())
}

/// A private page's sign-in goes back to the page with a code to sign in
/// with, `302 Found`, and as Node sets `Response.setNoCacheHeaders` first,
/// nothing on the way keeps the address that carries it.
async fn a_private_pages_sign_in_code_is_sent_on_and_never_kept() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    for (kind, path) in [
        (PrivateResourceKind::StatusPage, "status-page"),
        (PrivateResourceKind::Dashboard, "dashboard"),
        (PrivateResourceKind::Form, "form"),
    ] {
        let (resource, provider) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        let page = format!("https://{path}.example.com/");
        app.store.seed_private_resource(PrivateResourceConfig {
            kind,
            resource_id: resource.clone(),
            project_id: resource.clone(),
            require_sign_in: true,
            allow_password_sign_in: false,
            public_url: page.clone(),
            name: "Private Page".to_string(),
            allow_magic_link_sign_in: true,
        });
        let mut private_provider = saml_provider(&provider, &idp, &[]);
        private_provider.owner_id = Some(resource.clone());
        app.store.seed_saml_provider(private_provider);
        let sp = match kind {
            PrivateResourceKind::StatusPage => SamlServiceProvider::for_status_page_sso(
                HttpProtocol::Https,
                HOST,
                &resource,
                &provider,
            ),
            PrivateResourceKind::Dashboard => SamlServiceProvider::for_dashboard_sso(
                HttpProtocol::Https,
                HOST,
                &resource,
                &provider,
            ),
            PrivateResourceKind::Form => {
                SamlServiceProvider::for_form_sso(HttpProtocol::Https, HOST, &resource, &provider)
            }
        };
        let response = STANDARD.encode(idp.response(&sp, "ada@example.com")?);
        let acs = format!("/api/identity/{path}-idp-login/{resource}/{provider}");
        let (status, headers, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
        assert_eq!(status, StatusCode::FOUND, "{acs}");
        let to = location(&headers)?;
        assert!(to.starts_with(&format!("{page}?loginCode=")), "{acs}: {to}");
        for (name, value) in [
            (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
            (header::PRAGMA, "no-cache"),
            (header::EXPIRES, "0"),
        ] {
            assert_eq!(
                headers.get(&name).map(|v| v.to_str()).transpose()?,
                Some(value),
                "{acs}: {name}"
            );
        }
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_sign_in_lands_on_the_dashboard_at_the_servers_address,
    a_private_pages_sign_in_code_is_sent_on_and_never_kept,
);
