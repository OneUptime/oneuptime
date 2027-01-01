//! The mobile app signs in through an identity provider in the phone's own browser. What it leaves
//! there marks that one sign-in as the app's: the person's next one in the same browser is the
//! browser's own (#17223).

use crate::common::{
    query_value, saml_provider, user, App, Idp, TestResult, HOST, PROJECT, PROVIDER, TEAM,
};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::oidc::MobileSsoHandOff;
use ou_auth::passkeys::challenge_keys::sha256_b64url;
use ou_auth::router::{IdentityStore, SamlProviderConfig};
use ou_auth::saml::{GlobalSsoAttachment, SamlServiceProvider};
use ou_auth::HttpProtocol;
use serde_json::json;
use std::collections::BTreeMap;

const GLOBAL: &str = "6f4a5b7c-8d9e-4f0a-a1b2-3c4d5e6f7a8b";
pub const EXPIRED: &str =
    "This sign-in has expired or was already used. Sign in with single sign-on again in the app.";

/// The phone's browser: it keeps cookies, and gives up those an answer takes away.
#[derive(Clone, Default)]
pub struct Browser(BTreeMap<String, String>);

impl Browser {
    fn keep(&mut self, headers: &HeaderMap) -> TestResult {
        for cookie in headers.get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str()?;
            let pair = cookie.split(';').next().unwrap_or_default();
            let (name, value) = pair.split_once('=').ok_or("no cookie")?;
            if cookie.contains("Expires=Thu, 01 Jan 1970") {
                self.0.remove(name);
            } else {
                self.0.insert(name.to_string(), value.to_string());
            }
        }
        Ok(())
    }

    /// Where a request sends the browser; empty when it shows a page.
    pub async fn goes(
        &mut self,
        app: &App,
        method: Method,
        path: &str,
        form: &[(&str, &str)],
    ) -> Result<String, Box<dyn std::error::Error>> {
        let (_, headers, _) = self.asks(app, method, path, form).await?;
        let location = headers.get(header::LOCATION).map(|v| v.to_str());
        Ok(location.transpose()?.unwrap_or_default().to_string())
    }

    /// What a request answers the browser.
    pub async fn asks(
        &mut self,
        app: &App,
        method: Method,
        path: &str,
        form: &[(&str, &str)],
    ) -> Result<(StatusCode, HeaderMap, String), Box<dyn std::error::Error>> {
        let cookies: Vec<String> = self.0.iter().map(|(n, v)| format!("{n}={v}")).collect();
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, cookies.join("; "))
            .body(Body::from(body))?;
        let (status, headers, page) = app.send(request).await?;
        self.keep(&headers)?;
        Ok((status, headers, String::from_utf8(page)?))
    }
}

/// One of the two kinds of SAML provider, with its two addresses.
pub struct Provider {
    id: &'static str,
    pub start: String,
    pub callback: String,
    pub sp: SamlServiceProvider,
}

pub fn providers(app: &App, idp: &Idp) -> [Provider; 2] {
    app.seed_project_saml(idp, 10);
    app.store.seed_saml_provider(SamlProviderConfig {
        owner_id: None,
        global_attachments: vec![GlobalSsoAttachment {
            project_id: PROJECT.to_string(),
            is_enabled: true,
            valid_team_ids: vec![TEAM.to_string()],
        }],
        ..saml_provider(GLOBAL, idp, &[])
    });
    [
        Provider {
            id: PROVIDER,
            start: format!("/api/identity/sso/{PROJECT}/{PROVIDER}"),
            callback: format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"),
            sp: SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER),
        },
        Provider {
            id: GLOBAL,
            start: format!("/api/identity/global-sso/{GLOBAL}"),
            callback: format!("/api/identity/global-idp-login/{GLOBAL}"),
            sp: SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, GLOBAL),
        },
    ]
}

/// The app opens the browser at `provider`'s start: the RelayState it is sent on with.
pub async fn app_starts(
    app: &App,
    browser: &mut Browser,
    provider: &Provider,
    verifier: &str,
    state: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let challenge = sha256_b64url(verifier);
    let start = format!(
        "{}?mobile=true&state={state}&codeChallenge={challenge}&codeChallengeMethod=S256",
        provider.start
    );
    let location = browser.goes(app, Method::GET, &start, &[]).await?;
    let intent = MobileSsoHandOff::intent_cookie_name(provider.id);
    assert!(browser.0.contains_key(&intent), "{location}");
    query_value(&location, "RelayState")
}

async fn after_the_apps_sign_in_the_browsers_own_stays_in_the_browser() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let mut blocked = user("blocked@example.com", "Blocked-Password-1")?;
    blocked.is_blocked = true;
    app.store.upsert_user(blocked).await?;
    app.knows("ann@example.com").await?;
    let (verifier, state) = ("v".repeat(64), "s".repeat(48));
    for provider in providers(&app, &idp) {
        let intent = MobileSsoHandOff::intent_cookie_name(provider.id);
        let answered = |email: &str| {
            idp.response(&provider.sp, email)
                .map(|x| STANDARD.encode(x))
        };
        let mut browser = Browser::default();
        let relay = app_starts(&app, &mut browser, &provider, &verifier, &state).await?;
        let phone_with_the_start = browser.clone();
        let response = answered("ann@example.com")?;
        let form = [
            ("SAMLResponse", response.as_str()),
            ("RelayState", relay.as_str()),
        ];
        let location = browser
            .goes(&app, Method::POST, &provider.callback, &form)
            .await?;
        assert!(
            location.starts_with("oneuptime://sso-callback?code="),
            "{location}"
        );
        assert_eq!(browser.0, BTreeMap::new());
        // The app sends the code to this server alone.
        let server = query_value(&location, "serverOrigin")?;
        assert_eq!(server, format!("https://{HOST}"));
        let code = query_value(&location, "code")?;
        let exchange = json!({ "code": code, "codeVerifier": verifier, "state": state });
        let (status, _, answer) = app
            .post("/api/identity/mobile-sso-exchange", exchange)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["email"], "ann@example.com");

        // Her next sign-in there is the browser's, also when the provider says nothing of who
        // asked for it.
        let response = answered("ann@example.com")?;
        let form = [("SAMLResponse", response.as_str())];
        let location = browser
            .goes(&app, Method::POST, &provider.callback, &form)
            .await?;
        assert!(
            location.contains(&format!("//{HOST}/dashboard")),
            "{location}"
        );
        assert!(browser.0.contains_key("user-token"), "{location}");

        // The app's sign-in finished once: the same one again is told to start over.
        let mut again = phone_with_the_start;
        let response = answered("ann@example.com")?;
        let form = [
            ("SAMLResponse", response.as_str()),
            ("RelayState", relay.as_str()),
        ];
        let location = again
            .goes(&app, Method::POST, &provider.callback, &form)
            .await?;
        assert_eq!(
            query_value(&location, "error")?,
            "sso_mobile_sign_in_expired"
        );
        assert_eq!(query_value(&location, "errorDescription")?, EXPIRED);

        // One that is refused after the provider's answer was checked is over too.
        let mut browser = Browser::default();
        let relay = app_starts(&app, &mut browser, &provider, &verifier, &state).await?;
        let response = answered("blocked@example.com")?;
        let form = [
            ("SAMLResponse", response.as_str()),
            ("RelayState", relay.as_str()),
        ];
        let location = browser
            .goes(&app, Method::POST, &provider.callback, &form)
            .await?;
        assert!(
            location.starts_with("oneuptime://sso-callback?error="),
            "{location}"
        );
        assert!(!browser.0.contains_key(&intent), "{location}");
        let response = answered("blocked@example.com")?;
        let form = [("SAMLResponse", response.as_str())];
        let location = browser
            .goes(&app, Method::POST, &provider.callback, &form)
            .await?;
        assert!(!location.starts_with("oneuptime:"), "{location}");
    }
    Ok(())
}

/// Whatever is wrong with an exchange, the app has one sentence to show.
async fn an_exchange_that_is_not_whole_is_refused_in_words_for_people() -> TestResult {
    let app = App::new()?;
    let (code, verifier, state) = ("c".repeat(43), "v".repeat(64), "s".repeat(48));
    for body in [
        json!({}),
        json!([]),
        json!({ "codeVerifier": verifier, "state": state }),
        json!({ "code": 5, "codeVerifier": verifier, "state": state }),
        json!({ "code": code, "codeVerifier": verifier, "state": state }),
    ] {
        let (status, _, answer) = app
            .post("/api/identity/mobile-sso-exchange", body.clone())
            .await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, json!({ "error": EXPIRED })),
            "{body}"
        );
    }
    Ok(())
}

ou_auth::twin_tests!(
    after_the_apps_sign_in_the_browsers_own_stays_in_the_browser,
    an_exchange_that_is_not_whole_is_refused_in_words_for_people,
);
