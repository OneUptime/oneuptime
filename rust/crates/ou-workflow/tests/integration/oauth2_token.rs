//! An OAuth 2.0 variable's access token, as a run gets it: asked of the identity provider
//! the variable names with the request Node's `OAuth2TokenClient` sends, the answer read
//! as it reads it - and quoted as it quotes it when it holds no token - and the token kept
//! on the variable, with when it expires and the refresh token the provider rotated to,
//! as `WorkflowVariableOAuthToken` keeps it. A refresh that fails is written on the
//! variable and fails with the reason.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PermissionScope, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_testkit::TestPgDatabase;
use ou_workflow::oauth2_token::{
    build_token_request, compute_expires_at, jwt_expiry, outbound_user_agent, parse_token_response,
    request_token, OAuth2ClientAuthentication, OAuth2GrantType, OAuth2TokenHttpResponse,
    OAuth2TokenRequestConfig, PgOAuth2TokenRefresher, PinnedTokenTransport,
    OAUTH2_TOKEN_REQUEST_TIMEOUT, OAUTH2_TOKEN_RESPONSE_MAX_BYTES,
};
use ou_workflow::{
    build_router, InMemoryBaseModelStore, InMemoryWorkflowQueue, InMemoryWorkflowStore,
    OAuth2TokenRefresher, WorkflowEngine, WorkflowError, WorkflowState, WorkflowVariable,
    WorkflowVariableType,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const TOKEN_URL: &str = "https://login.example.com/oauth2/token";
const CLIENT_SECRET: &str = "s3cr3t-value-~._";
const REFRESH_TOKEN: &str = "1//refresh-token-value";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 22, 12, 0, 0)
        .single()
        .unwrap_or_default()
}

fn client_credentials() -> OAuth2TokenRequestConfig {
    OAuth2TokenRequestConfig {
        grant_type: Some("Client Credentials".to_string()),
        token_url: TOKEN_URL.to_string(),
        client_id: "client-123".to_string(),
        client_secret: Some(CLIENT_SECRET.to_string()),
        ..OAuth2TokenRequestConfig::default()
    }
}

fn refresh_token_grant() -> OAuth2TokenRequestConfig {
    OAuth2TokenRequestConfig {
        grant_type: Some("Refresh Token".to_string()),
        refresh_token: Some(REFRESH_TOKEN.to_string()),
        ..client_credentials()
    }
}

fn decode_basic(header: Option<&str>) -> String {
    header
        .and_then(|header| header.strip_prefix("Basic "))
        .and_then(|encoded| {
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .ok()
        })
        .map(|decoded| String::from_utf8_lossy(&decoded).into_owned())
        .unwrap_or_else(|| "<no Basic header>".to_string())
}

fn fields(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect()
}

#[test]
fn client_credentials_go_in_a_basic_header_and_nowhere_else() -> TestResult {
    let request = build_token_request(&client_credentials(), OAUTH2_TOKEN_REQUEST_TIMEOUT)?;
    assert_eq!(request.url, TOKEN_URL);
    assert_eq!(
        request.body,
        fields(&[("grant_type", "client_credentials")])
    );
    assert_eq!(
        decode_basic(request.header("Authorization")),
        "client-123:s3cr3t-value-~._"
    );
    assert_eq!(request.header("Accept"), Some("application/json"));
    assert_eq!(
        request.header("Content-Type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(request.timeout, Duration::from_secs(20));
    assert_eq!(request.form(), "grant_type=client_credentials");
    Ok(())
}

#[test]
fn the_basic_credentials_are_each_encoded_before_they_are_joined() -> TestResult {
    let config = OAuth2TokenRequestConfig {
        client_id: "tenant:app".to_string(),
        client_secret: Some("a+b/c=d e%~._-".to_string()),
        ..client_credentials()
    };
    let request = build_token_request(&config, OAUTH2_TOKEN_REQUEST_TIMEOUT)?;
    assert_eq!(
        decode_basic(request.header("Authorization")),
        "tenant%3Aapp:a%2Bb%2Fc%3Dd%20e%25~._-"
    );
    Ok(())
}

#[test]
fn credentials_go_in_the_body_when_the_variable_says_so() -> TestResult {
    let config = OAuth2TokenRequestConfig {
        client_authentication: OAuth2ClientAuthentication::RequestBody,
        ..client_credentials()
    };
    let request = build_token_request(&config, OAUTH2_TOKEN_REQUEST_TIMEOUT)?;
    assert_eq!(request.header("Authorization"), None);
    assert_eq!(
        request.body,
        fields(&[
            ("grant_type", "client_credentials"),
            ("client_id", "client-123"),
            ("client_secret", CLIENT_SECRET),
        ])
    );
    Ok(())
}

#[test]
fn a_refresh_token_grant_sends_the_refresh_token_and_a_public_client_names_itself() -> TestResult {
    let request = build_token_request(&refresh_token_grant(), OAUTH2_TOKEN_REQUEST_TIMEOUT)?;
    assert_eq!(
        request.body,
        fields(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", REFRESH_TOKEN)
        ])
    );
    assert!(decode_basic(request.header("Authorization")).starts_with("client-123:"));

    let public = OAuth2TokenRequestConfig {
        client_secret: None,
        ..refresh_token_grant()
    };
    let request = build_token_request(&public, OAUTH2_TOKEN_REQUEST_TIMEOUT)?;
    assert_eq!(request.header("Authorization"), None);
    assert_eq!(
        request.body,
        fields(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", REFRESH_TOKEN),
            ("client_id", "client-123"),
        ])
    );
    Ok(())
}

#[test]
fn extras_are_sent_but_never_overwrite_the_requests_own_fields() -> TestResult {
    let config = OAuth2TokenRequestConfig {
        client_authentication: OAuth2ClientAuthentication::RequestBody,
        scope: Some("  real-scope  ".to_string()),
        client_id: "  client-123  ".to_string(),
        token_url: format!("  {TOKEN_URL}  "),
        additional_parameters: [
            ("audience", "https://api.example.com"),
            ("grant_type", "password"),
            ("CLIENT_SECRET", "attacker"),
            ("scope", "admin"),
            ("", "blank"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect(),
        ..client_credentials()
    };
    let request = build_token_request(&config, Duration::from_millis(1234))?;
    let mut body = request.body.clone();
    body.sort();
    assert_eq!(
        body,
        fields(&[
            ("audience", "https://api.example.com"),
            ("client_id", "client-123"),
            ("client_secret", CLIENT_SECRET),
            ("grant_type", "client_credentials"),
            ("scope", "real-scope"),
        ])
    );
    assert_eq!(request.url, TOKEN_URL);
    assert_eq!(request.timeout, Duration::from_millis(1234));

    let blank_scope = OAuth2TokenRequestConfig {
        scope: Some("   ".to_string()),
        ..client_credentials()
    };
    let request = build_token_request(&blank_scope, OAUTH2_TOKEN_REQUEST_TIMEOUT)?;
    assert_eq!(request.field("scope"), None);
    Ok(())
}

#[test]
fn a_config_that_cannot_work_is_refused_before_anything_is_sent() {
    let cases = [
        (
            OAuth2TokenRequestConfig {
                token_url: " ".to_string(),
                ..client_credentials()
            },
            "The token URL is not set.",
        ),
        (
            OAuth2TokenRequestConfig {
                client_id: String::new(),
                ..client_credentials()
            },
            "The client ID is not set.",
        ),
        (
            OAuth2TokenRequestConfig {
                client_secret: Some(String::new()),
                ..client_credentials()
            },
            "The client secret is not set. The Client Credentials grant needs one.",
        ),
        (
            OAuth2TokenRequestConfig {
                refresh_token: None,
                ..refresh_token_grant()
            },
            "The refresh token is not set. Save one with Update Credentials.",
        ),
        (
            OAuth2TokenRequestConfig {
                grant_type: Some("Password".to_string()),
                ..client_credentials()
            },
            "Unsupported OAuth grant type: Password.",
        ),
    ];
    for (config, message) in cases {
        let refused = build_token_request(&config, OAUTH2_TOKEN_REQUEST_TIMEOUT)
            .map(|_| "sent".to_string())
            .unwrap_or_else(|error| error.message);
        assert_eq!(refused, message);
    }
}

fn json_response(status: u16, body: Value) -> OAuth2TokenHttpResponse {
    OAuth2TokenHttpResponse {
        status,
        body_text: body.to_string(),
        headers: [("content-type".to_string(), "application/json".to_string())].into(),
    }
}

/// A JWT with `payload`; its signature is nothing the client reads.
fn jwt(payload: Value) -> String {
    let encode =
        |value: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string());
    format!(
        "{}.{}.signature",
        encode(json!({ "alg": "RS256", "typ": "JWT" })),
        encode(payload)
    )
}

#[test]
fn a_token_answer_is_read_with_when_it_expires() -> TestResult {
    let token = parse_token_response(
        &json_response(
            200,
            json!({ "access_token": "at", "token_type": "Bearer", "expires_in": 3600, "scope": "api.read" }),
        ),
        Some(OAuth2GrantType::ClientCredentials),
        now(),
        &[],
    )?;
    assert_eq!(token.access_token, "at");
    assert_eq!(token.token_type.as_deref(), Some("Bearer"));
    assert_eq!(token.scope.as_deref(), Some("api.read"));
    assert_eq!(token.refresh_token, None);
    assert_eq!(
        token.expires_at,
        Some(now() + chrono::Duration::seconds(3600))
    );

    // Azure AD v1 sends expires_in as a string.
    let token = parse_token_response(
        &json_response(200, json!({ "access_token": "at", "expires_in": "1800" })),
        None,
        now(),
        &[],
    )?;
    assert_eq!(
        token.expires_at,
        Some(now() + chrono::Duration::seconds(1800))
    );

    // A rotated refresh token comes back.
    let token = parse_token_response(
        &json_response(
            200,
            json!({ "access_token": "at", "refresh_token": "rotated" }),
        ),
        Some(OAuth2GrantType::RefreshToken),
        now(),
        &[],
    )?;
    assert_eq!(token.refresh_token.as_deref(), Some("rotated"));

    // Form-encoded, as older endpoints answer whatever Accept says.
    let token = parse_token_response(
        &OAuth2TokenHttpResponse {
            status: 200,
            body_text: "access_token=gho_abc&token_type=bearer&scope=repo".to_string(),
            headers: [("content-type".to_string(), "text/plain".to_string())].into(),
        },
        None,
        now(),
        &[],
    )?;
    assert_eq!(token.access_token, "gho_abc");
    assert_eq!(token.scope.as_deref(), Some("repo"));
    Ok(())
}

#[test]
fn without_expires_in_a_jwts_exp_says_when_the_token_expires() -> TestResult {
    let exp = now().timestamp() + 900;
    let access_token = jwt(json!({ "sub": "client-123", "exp": exp }));
    let token = parse_token_response(
        &json_response(200, json!({ "access_token": access_token })),
        None,
        now(),
        &[],
    )?;
    assert_eq!(token.expires_at, Utc.timestamp_opt(exp, 0).single());

    // expires_in comes first.
    let token = parse_token_response(
        &json_response(
            200,
            json!({ "access_token": access_token, "expires_in": 60 }),
        ),
        None,
        now(),
        &[],
    )?;
    assert_eq!(
        token.expires_at,
        Some(now() + chrono::Duration::seconds(60))
    );

    // Neither: unknown.
    assert_eq!(compute_expires_at(None, "opaque-token", now()), None);
    assert_eq!(
        compute_expires_at(Some(&json!(0)), "opaque-token", now()),
        None
    );
    assert_eq!(jwt_expiry(&jwt(json!({ "exp": "soon" }))), None);
    assert_eq!(jwt_expiry("a.b"), None);
    Ok(())
}

fn refusal_of(response: &OAuth2TokenHttpResponse, secrets: &[Option<&str>]) -> String {
    refusal_for(response, Some(OAuth2GrantType::ClientCredentials), secrets)
}

fn refusal_for(
    response: &OAuth2TokenHttpResponse,
    grant_type: Option<OAuth2GrantType>,
    secrets: &[Option<&str>],
) -> String {
    match parse_token_response(response, grant_type, now(), secrets) {
        Ok(_) => "<the answer was read as a token>".to_string(),
        Err(error) => error.message,
    }
}

/// The provider's description is followed by a "." of Node's own, whatever it ends with.
#[test]
fn an_oauth_error_is_named_with_the_providers_words_and_what_to_do() {
    assert_eq!(
        refusal_of(
            &json_response(
                401,
                json!({ "error": "invalid_client", "error_description": "Client authentication failed." })
            ),
            &[]
        ),
        "The token endpoint refused the request (HTTP 401): invalid_client - Client authentication failed.. Check the client ID and client secret. If they are right, switch Client Authentication between HTTP Basic Header and Request Body - some providers accept only one of them."
    );
    assert_eq!(
        refusal_for(
            &json_response(400, json!({ "error": "invalid_grant" })),
            Some(OAuth2GrantType::RefreshToken),
            &[]
        ),
        "The token endpoint refused the request (HTTP 400): invalid_grant. The refresh token was rejected: it may have expired, been revoked, or already been used. Get a new one from your identity provider and save it with Update Credentials."
    );
    assert_eq!(
        refusal_of(&json_response(400, json!({ "error": "invalid_grant" })), &[]),
        "The token endpoint refused the request (HTTP 400): invalid_grant. The identity provider rejected the grant. Check that this client is allowed to use the client credentials grant."
    );
    assert_eq!(
        refusal_of(&json_response(400, json!({ "error": "unauthorized_client" })), &[]),
        "The token endpoint refused the request (HTTP 400): unauthorized_client. This client is not allowed to use the Client Credentials grant. Enable it for the application in your identity provider."
    );
    assert_eq!(
        refusal_of(&json_response(400, json!({ "error": "slow_down" })), &[]),
        "The token endpoint refused the request (HTTP 400): slow_down."
    );
    // GitHub answers 200 with an error object.
    assert_eq!(
        refusal_of(
            &json_response(
                200,
                json!({ "error": "bad_verification_code", "error_description": "The code passed is incorrect or expired." })
            ),
            &[]
        ),
        "The token endpoint refused the request (HTTP 200): bad_verification_code - The code passed is incorrect or expired.."
    );
}

#[test]
fn an_answer_with_no_token_says_what_it_was() {
    assert_eq!(
        refusal_of(&json_response(200, json!({ "issuer": "https://login.example.com" })), &[]),
        "The token endpoint answered without an access_token. Check that the Token URL is your identity provider's token endpoint and not its authorization or discovery endpoint."
    );
    let html = OAuth2TokenHttpResponse {
        status: 200,
        body_text: "<html><body><h1>Sign in</h1></body></html>".to_string(),
        headers: [("content-type".to_string(), "text/html".to_string())].into(),
    };
    assert_eq!(
        refusal_of(&html, &[]),
        "The token endpoint did not answer with JSON: Sign in. Check the Token URL."
    );
    let empty = OAuth2TokenHttpResponse {
        status: 200,
        ..OAuth2TokenHttpResponse::default()
    };
    assert_eq!(
        refusal_of(&empty, &[]),
        "The token endpoint did not answer with JSON (the body was empty). Check the Token URL."
    );
}

const BODY_PREFIX: &str = "The token endpoint answered HTTP 502: ";
const BODY_SUFFIX: &str = ". Check the Token URL.";
const EMPTY_BODY_MESSAGE: &str =
    "The token endpoint answered HTTP 502 with an empty body. Check the Token URL.";
const DESCRIPTION_PREFIX: &str =
    "The token endpoint refused the request (HTTP 503): temporarily_unavailable - ";
const REDIRECT_PREFIX: &str = "The token endpoint answered with a redirect (HTTP 302) to ";
const REDIRECT_SUFFIX: &str = ". OneUptime does not follow redirects on token requests; set the Token URL to the address the token endpoint actually answers on.";

fn quote_between(message: &str, start: &str, end: &str) -> String {
    message
        .strip_prefix(start)
        .and_then(|rest| rest.strip_suffix(end))
        .map_or_else(
            || format!("<not the message expected: {message}>"),
            str::to_string,
        )
}

/// What the message quotes of an error page a token endpoint answered with.
fn quote_of_page(body: &str) -> String {
    let message = refusal_of(
        &OAuth2TokenHttpResponse {
            status: 502,
            body_text: body.to_string(),
            headers: [("content-type".to_string(), "text/html".to_string())].into(),
        },
        &[],
    );
    match message == EMPTY_BODY_MESSAGE {
        true => String::new(),
        false => quote_between(&message, BODY_PREFIX, BODY_SUFFIX),
    }
}

/// What the message quotes of the error_description an OAuth error carried.
fn quote_of_description(description: &str) -> String {
    let message = refusal_of(
        &json_response(
            503,
            json!({ "error": "temporarily_unavailable", "error_description": description }),
        ),
        &[],
    );
    quote_between(&message, DESCRIPTION_PREFIX, ".")
}

/// What the message quotes of the address a redirect pointed at.
fn quote_of_redirect(location: &str) -> String {
    let message = refusal_of(
        &OAuth2TokenHttpResponse {
            status: 302,
            body_text: String::new(),
            headers: [("location".to_string(), location.to_string())].into(),
        },
        &[],
    );
    quote_between(&message, REDIRECT_PREFIX, REDIRECT_SUFFIX)
}

/// A `<` that starts markup, as a browser reads one: what no message may hold.
fn holds_markup_start(text: &str) -> bool {
    text.as_bytes().windows(2).any(|pair| {
        pair[0] == b'<' && (pair[1].is_ascii_alphabetic() || matches!(pair[1], b'/' | b'!' | b'?'))
    })
}

/// Answers token endpoints really send when something is wrong, and what Node quotes of
/// each.
const REAL_ERROR_PAGES: &[(&str, &str, &str)] = &[
    (
        "nginx's 502 page",
        "<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body>\r\n<center><h1>502 Bad Gateway</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n",
        "502 Bad Gateway 502 Bad Gateway nginx",
    ),
    (
        "Apache's 404 page",
        "<!DOCTYPE HTML PUBLIC \"-//IETF//DTD HTML 2.0//EN\">\n<html><head>\n<title>404 Not Found</title>\n</head><body>\n<h1>Not Found</h1>\n<p>The requested URL was not found on this server.</p>\n<hr>\n<address>Apache/2.4.58 (Ubuntu) Server at login.example.com Port 443</address>\n</body></html>\n",
        "404 Not Found Not Found The requested URL was not found on this server. Apache/2.4.58 (Ubuntu) Server at login.example.com Port 443",
    ),
    (
        "IIS's 404 page, its style rules inside a comment",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n<html xmlns=\"http://www.w3.org/1999/xhtml\">\n<head>\n<meta http-equiv=\"Content-Type\" content=\"text/html; charset=iso-8859-1\"/>\n<title>404 - File or directory not found.</title>\n<style type=\"text/css\">\n<!--\nbody{margin:0;font-size:.7em;font-family:Verdana, Arial, Helvetica, sans-serif;background:#EEEEEE;}\nfieldset{padding:0 15px 10px 15px;}\n-->\n</style>\n</head>\n<body>\n<div id=\"header\"><h1>Server Error</h1></div>\n<div id=\"content\">\n <div class=\"content-container\"><fieldset>\n  <h2>404 - File or directory not found.</h2>\n  <h3>The resource you are looking for might have been removed, had its name changed, or is temporarily unavailable.</h3>\n </fieldset></div>\n</div>\n</body>\n</html>\n",
        "404 - File or directory not found. Server Error 404 - File or directory not found. The resource you are looking for might have been removed, had its name changed, or is temporarily unavailable.",
    ),
    (
        "a load balancer's 503 page",
        "<html>\r\n<head><title>503 Service Temporarily Unavailable</title></head>\r\n<body>\r\n<center><h1>503 Service Temporarily Unavailable</h1></center>\r\n</body>\r\n</html>\r\n",
        "503 Service Temporarily Unavailable 503 Service Temporarily Unavailable",
    ),
    (
        "a block page with conditional comments, a script and a style",
        "<!DOCTYPE html>\n<!--[if lt IE 7]> <html class=\"no-js ie6 oldie\" lang=\"en-US\"> <![endif]-->\n<!--[if IE 7]>    <html class=\"no-js ie7 oldie\" lang=\"en-US\"> <![endif]-->\n<!--[if gt IE 8]><!--> <html class=\"no-js\" lang=\"en-US\"> <!--<![endif]-->\n<head>\n<title>Attention Required! | Cloudflare</title>\n<meta charset=\"UTF-8\" />\n<style>body{margin:0}</style>\n<script>(function(){window._cf_chl_opt={cvId: \"3\"};})();</script>\n</head>\n<body>\n<div id=\"cf-wrapper\">\n<h1 data-translate=\"block_headline\">Sorry, you have been blocked</h1>\n<h2 class=\"cf-subheadline\"><span data-translate=\"unable_to_access\">You are unable to access</span> login.example.com</h2>\n<p data-translate=\"blocked_why_detail\">This website is using a security service to protect itself from online attacks.</p>\n</div>\n</body>\n</html>\n",
        "Attention Required! | Cloudflare Sorry, you have been blocked You are unable to access login.example.com This website is using a security service to protect itself from online attacks.",
    ),
    (
        "a sign-in page, which a Token URL set to the authorization endpoint answers",
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Sign in to Example</title><script>window.__CONFIG__ = {\"next\":\"/token?a=1&b=2\"};</script><link rel=\"stylesheet\" href=\"/s.css\"></head><body><form method=\"post\" action=\"/login\"><label for=\"u\">Username or email</label><input id=\"u\" name=\"username\" type=\"text\"><button type=\"submit\">Sign In</button></form></body></html>",
        "Sign in to Example Username or email Sign In",
    ),
    (
        "a JSON error that is not an OAuth error",
        "{\"message\":\"Not Found\",\"documentation_url\":\"https://docs.github.com/rest\"}",
        "{\"message\":\"Not Found\",\"documentation_url\":\"https://docs.github.com/rest\"}",
    ),
    ("a plain-text answer", "Bad Request", "Bad Request"),
    (
        "a plain-text answer ending in a line break",
        "Service Unavailable\n",
        "Service Unavailable",
    ),
    (
        "a page of a heading alone",
        "<html><body><h1>Sign in</h1></body></html>",
        "Sign in",
    ),
    ("an empty page", "", ""),
];

const REAL_DESCRIPTIONS: &[(&str, &str, &str)] = &[
    (
        "Microsoft Entra ID's, longer than a quote",
        "AADSTS7000215: Invalid client secret provided. Ensure the secret being sent in the request is the client secret value, not the client secret ID, for a secret added to app '9f2c1d44-7a3b-4c5d-8e6f-0a1b2c3d4e5f'. Trace ID: 0d1e2f3a-4b5c-6d7e-8f90-a1b2c3d4e5f6 Correlation ID: 1a2b3c4d-5e6f-7a8b-9c0d-e1f2a3b4c5d6 Timestamp: 2026-10-11 07:00:00Z",
        "AADSTS7000215: Invalid client secret provided. Ensure the secret being sent in the request is the client secret value, not the client secret ID, for a secret added to app '9f2c1d44-7a3b-4c5d-8e6f-0a1b2c3d4e5f'. Trace ID: 0d1e2f3a-4b5c-6d7e-8f90-a1b2c3d4e5f6 Correlation ID: 1a2b3c4d-5e6f-7a8b-9c0d-e1…",
    ),
    (
        "Okta's",
        "The client secret supplied for a confidential client is invalid.",
        "The client secret supplied for a confidential client is invalid.",
    ),
    (
        "a limit stated with '<'",
        "expires_in must be < 3600",
        "expires_in must be < 3600",
    ),
    ("comparisons with no space", "x <= 5 and y<3", "x <= 5 and y<3"),
];

/// Markup a single pass of a tag pattern left behind, and the quote of each: the whole tag
/// or comment is out, and no `<` is left.
const LEFTOVER_PAGES: &[(&str, &str, &str)] = &[
    (
        "a comment holding '>'",
        "<html><!-- build > 42 --><body><h1>Bad Gateway</h1></body></html>",
        "Bad Gateway",
    ),
    (
        "a quoted attribute value holding '>'",
        "<p><a title=\"a > b\" href=\"/login\">Sign in</a> again</p>",
        "Sign in again",
    ),
    (
        "an unclosed tag",
        "<html><body>Error <img src=x onerror=alert(1)",
        "Error img src=x onerror=alert(1)",
    ),
    (
        "a tag inside a tag's name, before a script's end tag",
        "<scr<script>ipt>alert(1)</script>",
        "ipt>alert(1)",
    ),
    ("an unclosed end tag", "error <b>bold</b", "error bold/b"),
    ("an overlapping comment", "<!<!---->--", "--"),
    (
        "a tag before a tag",
        "<<script>script>alert(1)",
        "script>alert(1)",
    ),
    (
        "a comment holding a whole tag",
        "a<!-- x > <img src=x> -->b",
        "a b",
    ),
];

/// Script and style elements go whole, what they hold included.
const SCRIPT_AND_STYLE_PAGES: &[(&str, &str, &str)] = &[
    (
        "a script element, with a tag in what it holds",
        "<p>a</p><script>var b = \"<p>\";</script><p>c</p>",
        "a c",
    ),
    (
        "elements in upper case, with attributes",
        "<SCRIPT type=\"text/javascript\">if (a > b) { go(); }</SCRIPT>after",
        "after",
    ),
    ("a style element", "<style>p { color: red }</style>text", "text"),
    (
        "a script then a style, each more than once",
        "<script>1</script>a<style>2</style>b<script>3</script>c<style>4</style>d",
        "a b c d",
    ),
    (
        "a script element that never closes, whose tags the walk takes out",
        "<p>Error</p><script>var a = 1;",
        "Error var a = 1;",
    ),
    (
        "a script that closes, then one that never does",
        "<script>a</script>x<script>b",
        "x b",
    ),
    (
        "an end tag with a space before its '>'",
        "<script>if (a < b) { go(); }</script >after",
        "after",
    ),
    (
        "an end tag with more after its name",
        "<style media=\"all\">p { color: red }</style foo>text</p>",
        "text",
    ),
    (
        "an end tag closed by '/>'",
        "<script>track();</script/>after",
        "after",
    ),
    (
        "an end tag whose name goes on, which closes nothing",
        "<script>x</scripts>y",
        "x y",
    ),
    (
        "an end tag that never reaches its '>'",
        "<p>a</p><script>x</script",
        "a x/script",
    ),
    (
        "a script start in a comment",
        "<!-- <script> -->visible<!-- </script> -->",
        "visible",
    ),
    (
        "a script start in a quoted value",
        "<p title='<script>'>visible</p></script>",
        "visible",
    ),
    (
        "a script start inside a style element",
        "<style>/*<script>*/</style>visible<script>y</script>",
        "visible",
    ),
    (
        "elements whose names only start like script and style",
        "<scripture>The verse</scripture> <styles>matter</styles> invalid_client <script>x()</script>",
        "The verse matter invalid_client",
    ),
    (
        "a script start no end tag follows",
        "<p>Denied</p><script>var a = 1; <p>still script to a browser</p>",
        "Denied var a = 1; still script to a browser",
    ),
    (
        "a stray script start before a real script element",
        "<h1>Denied</h1><script src=x <p>hidden</p><script>var cfg = {};</script><p>Try again</p>",
        "Denied Try again",
    ),
];

#[test]
fn an_error_page_is_quoted_as_its_text_as_node_quotes_it() {
    for (case, body, quote) in REAL_ERROR_PAGES {
        assert_eq!(&quote_of_page(body), quote, "{case}");
    }
    for (case, description, quote) in REAL_DESCRIPTIONS {
        assert_eq!(&quote_of_description(description), quote, "{case}");
    }
    assert_eq!(
        quote_of_redirect("https://login.example.com/v2/token"),
        "https://login.example.com/v2/token"
    );
}

#[test]
fn markup_left_behind_by_a_single_pass_comes_out_whole_wherever_it_is_quoted() {
    for (case, body, quote) in LEFTOVER_PAGES {
        assert_eq!(&quote_of_page(body), quote, "{case}");
        assert!(!holds_markup_start(&quote_of_page(body)), "{case}");
        assert_eq!(&quote_of_description(body), quote, "{case} (description)");
        assert_eq!(&quote_of_redirect(body), quote, "{case} (redirect)");
    }
    for (case, body, quote) in SCRIPT_AND_STYLE_PAGES {
        assert_eq!(&quote_of_page(body), quote, "{case}");
        assert!(!holds_markup_start(&quote_of_page(body)), "{case}");
    }
}

#[test]
fn a_less_than_is_read_as_a_browser_reads_it() {
    assert_eq!(
        quote_of_description("a < b > c, 1<2, <= 9, end <"),
        "a < b > c, 1<2, <= 9, end <"
    );
    assert_eq!(
        quote_of_description("p99<threshold and a </b"),
        "p99threshold and a /b"
    );
    assert_eq!(
        quote_of_page("<p>&lt;img src=x onerror=alert(1)&gt; &amp;lt;b&amp;gt;</p>"),
        "&lt;img src=x onerror=alert(1)&gt; &amp;lt;b&amp;gt;"
    );
    assert_eq!(
        quote_of_page("hi <@U0123ABC> and <#C0123> and <!here> there"),
        "hi <@U0123ABC> and <#C0123> and there"
    );
    assert_eq!(
        quote_of_description("a<\u{2060}b <é <語"),
        "a<\u{2060}b <é <語"
    );
}

#[test]
fn a_megabyte_of_markup_is_read_in_linear_time() {
    let repeat_to = |unit: &str| unit.repeat(OAUTH2_TOKEN_RESPONSE_MAX_BYTES / unit.len());
    let cases = [
        ("tags that never close", repeat_to("<a")),
        (
            "a run of '<' before an unclosed value",
            format!("{}=\">", repeat_to("<")),
        ),
        (
            "values that open and close",
            format!("{}>", repeat_to("<a b=\"")),
        ),
        ("script elements that never close", repeat_to("<script")),
        ("style elements that never close", repeat_to("<style")),
        (
            "end tags that never reach their '>'",
            format!("<script>{}", repeat_to("</script ")),
        ),
        ("comment openings", format!("{}>", repeat_to("<!--"))),
        ("whitespace and control characters", repeat_to(" \t\u{1}\n")),
    ];
    for (case, body) in cases {
        let started = Instant::now();
        let message = refusal_of(
            &OAuth2TokenHttpResponse {
                status: 502,
                body_text: body,
                headers: [("content-type".to_string(), "text/html".to_string())].into(),
            },
            &[],
        );
        // Quadratic would take minutes; linear takes well under a second, even unoptimized.
        assert!(started.elapsed() < Duration::from_secs(10), "{case}");
        assert!(!holds_markup_start(&message), "{case}");
    }
}

/// `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(text, URI_COMPONENT).to_string()
}

#[test]
fn secrets_the_token_endpoint_echoes_are_taken_out_before_anything_else() {
    const SECRET_WITH_LESS_THAN: &str = "Ab<9xYz-client-secret";
    const SECRET_WITH_SPACES: &str = "pass  phrase\twith gaps";
    const SECRET_WITH_MARKUP: &str = "s3cr<b>et</b>-value";
    const ECHOED_REFRESH_TOKEN: &str = "1//0g-refresh-token-<value";
    let secrets = [
        Some(SECRET_WITH_LESS_THAN),
        Some(SECRET_WITH_SPACES),
        Some(SECRET_WITH_MARKUP),
        Some(ECHOED_REFRESH_TOKEN),
    ];
    let what_is_left = [
        "Ab9xYz-client-secret",
        "9xYz-client-secret",
        "pass phrase with gaps",
        "s3cret-value",
        "s3cr et -value",
        "1//0g-refresh-token-value",
    ];
    let holds_nothing_of_the_secrets = |message: &str| {
        let leaked = secrets
            .iter()
            .flatten()
            .copied()
            .chain(what_is_left)
            .any(|secret| {
                message.contains(secret) || message.contains(&encode_uri_component(secret))
            });
        !leaked && message.contains("[REDACTED]")
    };
    let page = |status: u16, body: String| OAuth2TokenHttpResponse {
        status,
        body_text: body,
        headers: [("content-type".to_string(), "text/html".to_string())].into(),
    };
    let answers = [
        page(
            400,
            format!("invalid client_secret={SECRET_WITH_LESS_THAN} for this tenant"),
        ),
        page(
            400,
            format!("<html><body><p>Rejected <code>{SECRET_WITH_MARKUP}</code> and <b>{SECRET_WITH_SPACES}</b></p><!-- {ECHOED_REFRESH_TOKEN} --></body></html>"),
        ),
        page(
            400,
            format!(
                "grant_type=refresh_token&refresh_token={}&client_secret={}",
                encode_uri_component(ECHOED_REFRESH_TOKEN),
                encode_uri_component(SECRET_WITH_LESS_THAN),
            ),
        ),
        json_response(
            401,
            json!({
                "error": "invalid_client",
                "error_description": format!("Client secret {SECRET_WITH_LESS_THAN} is not valid; got {SECRET_WITH_SPACES}")
            }),
        ),
        OAuth2TokenHttpResponse {
            status: 302,
            body_text: String::new(),
            headers: [(
                "location".to_string(),
                format!("https://login.example.com/error?echo={SECRET_WITH_MARKUP}"),
            )]
            .into(),
        },
    ];
    for answer in &answers {
        let message = refusal_of(answer, &secrets);
        assert!(holds_nothing_of_the_secrets(&message), "{message}");
    }
    assert_eq!(
        refusal_of(
            &page(
                400,
                format!("<p>Rejected <code>{SECRET_WITH_MARKUP}</code> for tenant acme</p>")
            ),
            &secrets
        ),
        "The token endpoint answered HTTP 400: Rejected [REDACTED] for tenant acme. Check the Token URL."
    );
}

#[test]
fn the_user_agent_names_oneuptime_and_its_release() {
    assert_eq!(
        outbound_user_agent("18.8.0"),
        "OneUptime/18.8.0 (+https://oneuptime.com)"
    );
    assert_eq!(
        outbound_user_agent(" 18.8.0 (build 5) "),
        "OneUptime/18.8.0build5 (+https://oneuptime.com)"
    );
    assert_eq!(
        outbound_user_agent("unknown"),
        "OneUptime (+https://oneuptime.com)"
    );
    assert_eq!(
        outbound_user_agent(""),
        "OneUptime (+https://oneuptime.com)"
    );
}

// ---------------------------------------------------------------------------------------
// The refresher, on a database, asking an identity provider on this machine.
// ---------------------------------------------------------------------------------------

const SECRET: &str = concat!("oauth2-token", "-encryption");
const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const STORED_SECRET: &str = "client secret/with+reserved";
const STORED_REFRESH_TOKEN: &str = "refresh-token-before";
const ROTATED_REFRESH_TOKEN: &str = "refresh-token-after";
const FRESH_TOKEN: &str = "fresh-access-token-7f3a";

/// A token request as the identity provider heard it.
#[derive(Debug, Clone)]
struct Heard {
    authorization: Option<String>,
    user_agent: Option<String>,
    content_type: Option<String>,
    form: Vec<(String, String)>,
}

/// An identity provider: what it heard, and what it answers.
#[derive(Clone)]
struct Provider {
    heard: Arc<Mutex<Vec<Heard>>>,
    answer: Arc<Mutex<(u16, Value)>>,
}

impl Provider {
    fn answering(&self, status: u16, body: Value) {
        *self.answer.lock() = (status, body);
    }

    fn heard(&self) -> Vec<Heard> {
        self.heard.lock().clone()
    }
}

async fn token_endpoint(
    State(provider): State<Provider>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    provider.heard.lock().push(Heard {
        authorization: header("authorization"),
        user_agent: header("user-agent"),
        content_type: header("content-type"),
        form: url::form_urlencoded::parse(&body).into_owned().collect(),
    });
    let (status, answer) = provider.answer.lock().clone();
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        axum::Json(answer),
    )
        .into_response()
}

/// An identity provider on this machine, and its token URL.
async fn identity_provider() -> Fallible<(Provider, String)> {
    let provider = Provider {
        heard: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new(Mutex::new((500, json!({})))),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = axum::Router::new()
        .route("/oauth2/token", axum::routing::post(token_endpoint))
        .with_state(provider.clone());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((provider, format!("http://{address}/oauth2/token")))
}

struct Harness {
    _database: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
}

async fn start() -> Fallible<Option<Harness>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Acme', 'acme')"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    Ok(Some(Harness {
        _database: database,
        pool,
        service,
    }))
}

/// The refresher a server runs, its transport let through to this machine's provider
/// alone, as `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` would let it.
fn refresher(harness: &Harness, policy: SsrfPolicy) -> PgOAuth2TokenRefresher {
    PgOAuth2TokenRefresher::new(
        Arc::clone(&harness.service),
        Arc::new(PinnedTokenTransport::new(
            policy,
            outbound_user_agent("18.8.0"),
        )),
        Semaphore::from_backend(None),
    )
}

fn to_this_machine() -> Fallible<SsrfPolicy> {
    Ok(SsrfPolicy {
        allowlist: vec![AllowlistEntry::parse("127.0.0.1").ok_or("no allowlist entry")?],
        ..SsrfPolicy::default()
    })
}

/// Creates an OAuth 2.0 variable with `columns` over a Refresh Token variable's settings,
/// as the API stores it (its secrets encrypted), and answers it as a run holds it.
async fn oauth_variable(
    harness: &Harness,
    token_url: &str,
    columns: Value,
) -> Fallible<WorkflowVariable> {
    let mut data = json!({
        "projectId": PROJECT, "name": "idp", "content": "", "isSecret": true,
        "variableType": "OAuth 2.0", "oauthGrantType": "Refresh Token",
        "oauthTokenUrl": token_url, "oauthClientId": "client-123",
        "oauthClientSecret": STORED_SECRET, "oauthRefreshToken": STORED_REFRESH_TOKEN,
        "oauthScope": "api.read", "oauthAdditionalParameters": { "audience": "https://api.example.com" },
        "oauthClientAuthenticationMethod": "HTTP Basic Header"
    });
    for (column, value) in columns.as_object().cloned().unwrap_or_default() {
        data[column] = value;
    }
    let created = harness
        .service
        .create(
            find_table("WorkflowVariable").ok_or("no WorkflowVariable table")?,
            data.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_string();
    Ok(WorkflowVariable {
        id,
        project_id: PROJECT.to_string(),
        workflow_id: None,
        name: "idp".to_string(),
        content: String::new(),
        is_secret: true,
        variable_type: WorkflowVariableType::OAuth2,
        oauth_access_token: None,
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: None,
    })
}

/// The variable as OneUptime reads it, its secrets decrypted.
async fn stored(harness: &Harness, variable: &WorkflowVariable) -> Fallible<PgRow> {
    Ok(harness
        .service
        .find_one_by_id(
            find_table("WorkflowVariable").ok_or("no WorkflowVariable table")?,
            Uuid::parse_str(&variable.id)?,
            None,
            &InteractionProps::root(),
        )
        .await?
        .ok_or("no such variable")?)
}

fn time_of(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

#[tokio::test]
async fn a_refresh_asks_the_provider_and_keeps_the_token_and_the_rotated_refresh_token(
) -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    provider.answering(
        200,
        json!({
            "access_token": FRESH_TOKEN, "token_type": "Bearer", "expires_in": 3600,
            "refresh_token": ROTATED_REFRESH_TOKEN
        }),
    );
    let variable = oauth_variable(&harness, &token_url, json!({})).await?;
    let refresher = refresher(&harness, to_this_machine()?);
    assert!(refresher.asks_identity_providers());

    let before = Utc::now();
    let token = refresher
        .refresh_token(&variable, before, Duration::from_secs(10))
        .await?;
    assert_eq!(token.access_token, FRESH_TOKEN);
    assert!(token.did_refresh);
    let expires_at = token.expires_at.ok_or("no expiry")?;
    assert!(expires_at >= before + chrono::Duration::seconds(3600));
    assert!(expires_at <= Utc::now() + chrono::Duration::seconds(3600));

    // The request Node sends: the refresh token in the form, the client in a Basic header.
    let heard = provider.heard();
    assert_eq!(heard.len(), 1);
    let request = &heard[0];
    let mut form = request.form.clone();
    form.sort();
    assert_eq!(
        form,
        fields(&[
            ("audience", "https://api.example.com"),
            ("grant_type", "refresh_token"),
            ("refresh_token", STORED_REFRESH_TOKEN),
            ("scope", "api.read"),
        ])
    );
    assert_eq!(
        decode_basic(request.authorization.as_deref()),
        "client-123:client%20secret%2Fwith%2Breserved"
    );
    assert_eq!(
        request.content_type.as_deref(),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        request.user_agent.as_deref(),
        Some("OneUptime/18.8.0 (+https://oneuptime.com)")
    );

    // Kept on the variable: the token, when it expires, when it was fetched, and the
    // refresh token the provider rotated to - the token and refresh token encrypted.
    let row = stored(&harness, &variable).await?;
    assert_eq!(row.get("oauthAccessToken"), Some(&json!(FRESH_TOKEN)));
    assert_eq!(
        row.get("oauthRefreshToken"),
        Some(&json!(ROTATED_REFRESH_TOKEN))
    );
    assert_eq!(
        time_of(&row, "oauthAccessTokenExpiresAt").map(|at| at.timestamp_millis()),
        Some(expires_at.timestamp_millis())
    );
    let refreshed_at = time_of(&row, "oauthLastRefreshedAt").ok_or("no oauthLastRefreshedAt")?;
    assert!(refreshed_at >= before);
    assert_eq!(
        row.get("oauthLastRefreshError").unwrap_or(&Value::Null),
        &Value::Null
    );
    let (at_rest_token, at_rest_refresh): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "oauthAccessToken", "oauthRefreshToken" FROM "WorkflowVariable" WHERE "_id" = $1::uuid"#,
    )
    .bind(&variable.id)
    .fetch_one(&harness.pool)
    .await?;
    assert!(at_rest_token.is_some_and(|token| !token.contains(FRESH_TOKEN)));
    assert!(at_rest_refresh.is_some_and(|token| !token.contains(ROTATED_REFRESH_TOKEN)));

    // A token with more than a minute left is handed out as it is, to any run.
    let again = refresher
        .refresh_token(&variable, Utc::now(), Duration::from_secs(10))
        .await?;
    assert_eq!(again.access_token, FRESH_TOKEN);
    assert!(!again.did_refresh);
    assert_eq!(provider.heard().len(), 1);

    // Refresh now (the Dashboard's button) asks again, with the rotated refresh token, and
    // a provider that rotates nothing leaves the refresh token kept as it is.
    provider.answering(
        200,
        json!({ "access_token": "second-token", "expires_in": 3600 }),
    );
    let forced = refresher
        .access_token(&variable.id, true, None, Duration::from_secs(10))
        .await?;
    assert_eq!(forced.access_token, "second-token");
    let heard = provider.heard();
    assert_eq!(heard.len(), 2);
    assert!(heard[1].form.contains(&(
        "refresh_token".to_string(),
        ROTATED_REFRESH_TOKEN.to_string()
    )));
    let row = stored(&harness, &variable).await?;
    assert_eq!(row.get("oauthAccessToken"), Some(&json!("second-token")));
    assert_eq!(
        row.get("oauthRefreshToken"),
        Some(&json!(ROTATED_REFRESH_TOKEN))
    );
    Ok(())
}

/// What the token endpoint answers is kept and sent as it came, one that looks encrypted too:
/// whoever set the endpoint is not sent what it is the ciphertext of.
#[tokio::test]
async fn a_token_that_looks_encrypted_is_kept_as_the_provider_gave_it() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    let seen = ou_crypto::encrypt("the password of another", SECRET);
    provider.answering(
        200,
        json!({ "access_token": seen, "expires_in": 3600, "refresh_token": seen }),
    );
    let variable = oauth_variable(&harness, &token_url, json!({})).await?;
    let refresher = refresher(&harness, to_this_machine()?);
    for did_refresh in [true, false] {
        let token = refresher
            .refresh_token(&variable, Utc::now(), Duration::from_secs(10))
            .await?;
        assert_eq!(token.did_refresh, did_refresh);
        assert_eq!(token.access_token, seen);
    }
    refresher
        .access_token(&variable.id, true, None, Duration::from_secs(10))
        .await?;
    let sent_back = ("refresh_token".to_string(), seen);
    assert!(provider.heard()[1].form.contains(&sent_back));
    Ok(())
}

#[tokio::test]
async fn a_token_with_no_expiry_does_for_the_runs_that_started_before_it_was_fetched() -> TestResult
{
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    provider.answering(200, json!({ "access_token": "opaque-token" }));
    let variable = oauth_variable(
        &harness,
        &token_url,
        json!({
            "oauthGrantType": "Client Credentials", "oauthRefreshToken": null,
            "oauthClientAuthenticationMethod": "Request Body", "oauthScope": null,
            "oauthAdditionalParameters": null
        }),
    )
    .await?;
    let refresher = refresher(&harness, to_this_machine()?);

    let run_started_at = Utc::now();
    let first = refresher
        .refresh_token(&variable, run_started_at, Duration::from_secs(10))
        .await?;
    assert!(first.did_refresh);
    assert_eq!(first.expires_at, None);
    let heard = provider.heard();
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].authorization, None);
    let mut form = heard[0].form.clone();
    form.sort();
    assert_eq!(
        form,
        fields(&[
            ("client_id", "client-123"),
            ("client_secret", STORED_SECRET),
            ("grant_type", "client_credentials"),
        ])
    );

    // A run that started before the token was fetched takes it.
    let same_run = refresher
        .refresh_token(&variable, run_started_at, Duration::from_secs(10))
        .await?;
    assert!(!same_run.did_refresh);
    assert_eq!(provider.heard().len(), 1);

    // A run that started after asks for its own.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let later_run = refresher
        .refresh_token(&variable, Utc::now(), Duration::from_secs(10))
        .await?;
    assert!(later_run.did_refresh);
    assert_eq!(provider.heard().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_refresh_that_fails_is_written_on_the_variable_and_fails_with_the_reason() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    provider.answering(
        400,
        json!({ "error": "invalid_grant", "error_description": "Token has been expired or revoked." }),
    );
    let variable = oauth_variable(&harness, &token_url, json!({})).await?;
    let refresher = refresher(&harness, to_this_machine()?);

    // Node ends the provider's sentence with a "." of its own, as here.
    let reason = "The token endpoint refused the request (HTTP 400): invalid_grant - Token has been expired or revoked.. The refresh token was rejected: it may have expired, been revoked, or already been used. Get a new one from your identity provider and save it with Update Credentials.";
    let refused = refresher
        .refresh_token(&variable, Utc::now(), Duration::from_secs(10))
        .await;
    assert!(
        matches!(&refused, Err(WorkflowError::BadData(message)) if message == reason),
        "{refused:?}"
    );
    let row = stored(&harness, &variable).await?;
    assert_eq!(row.get("oauthLastRefreshError"), Some(&json!(reason)));
    assert!(time_of(&row, "oauthLastRefreshErrorAt").is_some());
    assert_eq!(
        row.get("oauthAccessToken").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(
        row.get("oauthRefreshToken"),
        Some(&json!(STORED_REFRESH_TOKEN))
    );

    // The next refresh that works clears it.
    provider.answering(
        200,
        json!({ "access_token": FRESH_TOKEN, "expires_in": 600 }),
    );
    refresher
        .refresh_token(&variable, Utc::now(), Duration::from_secs(10))
        .await?;
    let row = stored(&harness, &variable).await?;
    assert_eq!(
        row.get("oauthLastRefreshError").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(
        row.get("oauthLastRefreshErrorAt").unwrap_or(&Value::Null),
        &Value::Null
    );
    Ok(())
}

#[tokio::test]
async fn a_token_url_on_this_machine_is_never_sent_credentials_by_a_server() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    provider.answering(200, json!({ "access_token": FRESH_TOKEN }));
    let variable = oauth_variable(&harness, &token_url, json!({})).await?;
    // The policy a server runs with: loopback is never allowed.
    let refresher = refresher(
        &harness,
        SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        },
    );
    let refused = refresher
        .refresh_token(&variable, Utc::now(), Duration::from_secs(10))
        .await;
    let Err(WorkflowError::BadData(reason)) = refused else {
        return Err(format!("not refused: {refused:?}").into());
    };
    assert_eq!(
        reason,
        "Could not reach the token endpoint: OAuth token URL host 127.0.0.1 is not allowed: \
         loopback address."
    );
    assert!(provider.heard().is_empty());
    let row = stored(&harness, &variable).await?;
    assert_eq!(row.get("oauthLastRefreshError"), Some(&json!(reason)));
    Ok(())
}

/// A provider that gives no answer is told in a run's error, which never shows its URL.
#[tokio::test]
async fn a_token_endpoint_that_gives_no_answer_is_told_without_its_url() -> TestResult {
    let closed = ou_runtime::testing::address_of_its_own()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let provider = listener.local_addr()?;
    // It hangs up on the first request, and leaves the next waiting.
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let _ = socket.read(&mut [0; 4096]).await;
        }
        let _waiting = listener.accept().await;
        std::future::pending::<()>().await;
    });
    let transport = PinnedTokenTransport::new(to_this_machine()?, outbound_user_agent("18.8.0"));
    for (address, why) in [
        (closed, "Connection Refused."),
        (provider, "Connection Reset."),
        (provider, "it did not answer within 1 seconds."),
    ] {
        let config = OAuth2TokenRequestConfig {
            token_url: format!("http://{address}/oauth2/token?tenant=acme"),
            ..client_credentials()
        };
        let asked = request_token(&transport, &config, now(), Duration::from_secs(1)).await;
        let reason = asked.err().map(|error| error.to_string());
        let expected = format!("Could not reach the token endpoint: {why}");
        assert_eq!(reason, Some(expected));
    }
    Ok(())
}

/// The test runs itself again as a child process behind an outbound proxy that opens no
/// connection.
#[tokio::test]
async fn a_token_request_the_outbound_proxy_held_back_says_so() -> Result<(), TestError> {
    if is_behind_a_proxy() {
        let policy = SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        };
        let transport = PinnedTokenTransport::new(policy, outbound_user_agent("18.8.0"));
        let config = OAuth2TokenRequestConfig {
            token_url: "https://127.0.0.1:8443/oauth2/token".to_string(),
            ..client_credentials()
        };
        let asked = request_token(&transport, &config, now(), Duration::from_secs(20)).await;
        let reason = asked.err().map(|error| error.to_string());
        let expected = "Could not reach the token endpoint: The outbound proxy did not open a connection to 127.0.0.1:8443: it answered 502 Bad Gateway. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host.";
        assert_eq!(reason.as_deref(), Some(expected));
        return Ok(());
    }
    let test = "oauth2_token::a_token_request_the_outbound_proxy_held_back_says_so";
    assert_eq!(
        run_behind_a_proxy(test, "").await?,
        ["CONNECT 127.0.0.1:8443"]
    );
    Ok(())
}

#[tokio::test]
async fn only_an_oauth_variable_that_is_there_has_a_token() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let refresher = refresher(&harness, to_this_machine()?);
    let missing = refresher
        .access_token(
            &Uuid::new_v4().to_string(),
            true,
            None,
            Duration::from_secs(1),
        )
        .await;
    assert!(
        matches!(&missing, Err(WorkflowError::BadData(message)) if message == "Workflow variable not found."),
        "{missing:?}"
    );
    let created = harness
        .service
        .create(
            find_table("WorkflowVariable").ok_or("no WorkflowVariable table")?,
            json!({ "projectId": PROJECT, "name": "plain", "content": "x", "isSecret": false, "variableType": "Text" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?;
    let text = refresher
        .access_token(id, true, None, Duration::from_secs(1))
        .await;
    assert!(
        matches!(&text, Err(WorkflowError::BadData(message)) if message == "\"plain\" is not an OAuth 2.0 variable, so it has no access token to refresh."),
        "{text:?}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------
// "Refresh now": POST /api/workflow-variable/:id/refresh-oauth-token.
// ---------------------------------------------------------------------------------------

/// A member of `project` holding `permissions`, signed in: their `user-token` cookie.
fn signed_in(
    resolver: &InMemoryAuthResolver,
    project: &str,
    permissions: &[&str],
) -> Fallible<String> {
    let user = Uuid::new_v4().to_string();
    resolver.set_user_global_permissions(
        &user,
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        &user,
        project,
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|permission| UserPermission::allow(*permission))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user,
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
    })?;
    Ok(format!("user-token={token}"))
}

/// "Refresh now" for `variable_id`, by the caller with `cookie` in `project`: the status,
/// and the answer.
async fn refresh_now(
    app: &axum::Router,
    variable_id: &str,
    cookie: Option<&str>,
    project: &str,
) -> Fallible<(StatusCode, Value)> {
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(format!(
            "/api/workflow-variable/{variable_id}/refresh-oauth-token"
        ))
        .header("content-type", "application/json")
        .header("tenantid", project);
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    let response =
        tower::ServiceExt::oneshot(app.clone(), request.body(axum::body::Body::from("{}"))?)
            .await?;
    let status = response.status();
    let body = http_body_util::BodyExt::collect(response.into_body())
        .await?
        .to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}

/// The Dashboard's "Refresh now", as Node's `WorkflowVariableAPI` serves it: a new token is
/// asked of the identity provider for someone who may edit the variable, even while the one
/// it holds would still do, and the answer says when it expires and never carries it; the
/// variable of another project, or one the caller may only read, is refused before anyone
/// is asked.
#[tokio::test]
async fn refresh_now_asks_the_provider_for_an_editor_and_tells_when_the_token_expires() -> TestResult
{
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    provider.answering(
        200,
        json!({ "access_token": FRESH_TOKEN, "token_type": "Bearer", "expires_in": 3600 }),
    );
    let variable = oauth_variable(&harness, &token_url, json!({})).await?;
    let plain = harness
        .service
        .create(
            find_table("WorkflowVariable").ok_or("no WorkflowVariable table")?,
            json!({ "projectId": PROJECT, "name": "plain", "content": "x", "isSecret": false })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_string();

    let resolver = Arc::new(InMemoryAuthResolver::new("refresh-now-signing"));
    let other_project = Uuid::new_v4().to_string();
    for project in [PROJECT, other_project.as_str()] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let editor = signed_in(&resolver, PROJECT, &["WorkflowAdmin"])?;
    let viewer = signed_in(&resolver, PROJECT, &["Viewer"])?;
    let outsider = signed_in(&resolver, &other_project, &["ProjectOwner"])?;
    let mut state = WorkflowState::in_memory(
        "cluster-key",
        Arc::new(InMemoryWorkflowStore::default()),
        Arc::new(InMemoryWorkflowQueue::default()),
        Arc::new(InMemoryBaseModelStore::default()),
    );
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&state.store), Arc::clone(&state.queue));
    engine.oauth_refresher = Arc::new(refresher(&harness, to_this_machine()?));
    state.engine = Arc::new(engine);
    state.auth_resolver = Some(resolver as Arc<dyn AuthResolver>);
    let app = build_router(Arc::new(state));

    let asked_at = Utc::now();
    let (status, answer) = refresh_now(&app, &variable.id, Some(&editor), PROJECT).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!answer.to_string().contains(FRESH_TOKEN), "{answer}");
    let expires_at = answer["oauthAccessTokenExpiresAt"]
        .as_str()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .ok_or("no expiry")?;
    assert!(expires_at.timestamp() >= (asked_at + chrono::Duration::seconds(3590)).timestamp());
    assert!(answer["oauthLastRefreshedAt"].is_string(), "{answer}");
    let kept = stored(&harness, &variable).await?;
    assert_eq!(kept["oauthAccessToken"], json!(FRESH_TOKEN));
    // The token held would do for an hour: "Refresh now" asks all the same.
    let (status, _) = refresh_now(&app, &variable.id, Some(&editor), PROJECT).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(provider.heard().len(), 2);

    // Refused before anyone is asked.
    let not_found =
        json!({ "error": "Workflow variable not found, or you do not have access to it." });
    let (status, answer) = refresh_now(&app, &variable.id, Some(&viewer), PROJECT).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(answer["error"].is_string(), "{answer}");
    let (status, answer) = refresh_now(&app, &variable.id, Some(&outsider), &other_project).await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, not_found.clone())
    );
    let (status, answer) = refresh_now(&app, "not-an-id", Some(&editor), PROJECT).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, not_found));
    let (status, answer) = refresh_now(&app, &plain, Some(&editor), PROJECT).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "\"plain\" is not an OAuth 2.0 variable, so it has no access token to refresh." })
        )
    );
    let (status, _) = refresh_now(&app, &variable.id, None, PROJECT).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(provider.heard().len(), 2);

    // A refresh the provider refuses answers with its words, which the variable now keeps.
    provider.answering(
        400,
        json!({ "error": "invalid_grant", "error_description": "The refresh token was revoked" }),
    );
    let (status, answer) = refresh_now(&app, &variable.id, Some(&editor), PROJECT).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let reason = answer["message"].as_str().ok_or("no message")?;
    assert!(reason.contains("The refresh token was revoked"), "{reason}");
    let kept = stored(&harness, &variable).await?;
    assert_eq!(kept["oauthLastRefreshError"], json!(reason));
    Ok(())
}

async fn seed_table(
    pool: &PgPool,
    table_name: &str,
    defaults: Value,
    columns: Value,
) -> Fallible<String> {
    let mut record = defaults;
    record["_id"] = json!(Uuid::new_v4().to_string());
    record["version"] = json!(1);
    for (column, value) in columns.as_object().cloned().unwrap_or_default() {
        record[column] = value;
    }
    let id = record["_id"].as_str().unwrap_or_default().to_string();
    let names: Vec<String> = record
        .as_object()
        .map(|record| {
            record
                .keys()
                .map(|column| format!("\"{column}\""))
                .collect()
        })
        .unwrap_or_default();
    let names = names.join(", ");
    let sql = format!("INSERT INTO \"{table_name}\" ({names}) SELECT {names} FROM jsonb_populate_record(NULL::\"{table_name}\", $1)");
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&record)
        .execute(pool)
        .await?;
    Ok(id)
}

async fn seed_workflow(pool: &PgPool, columns: Value) -> Fallible<String> {
    let defaults = json!({
        "projectId": PROJECT,
        "name": "Workflow",
        "slug": Uuid::new_v4().to_string(),
        "isEnabled": true,
        "isArchived": false,
        "updatedAt": "2024-01-02T03:04:05Z"
    });
    seed_table(pool, "Workflow", defaults, columns).await
}

async fn seed_custom_role(pool: &PgPool, name: &str, permissions: &[&str]) -> Fallible<String> {
    let role_id = seed_table(
        pool,
        "CustomRole",
        json!({ "projectId": PROJECT, "slug": Uuid::new_v4().to_string() }),
        json!({ "name": name }),
    )
    .await?;
    for permission in permissions {
        seed_table(
            pool,
            "CustomRolePermission",
            json!({ "projectId": PROJECT, "customRoleId": role_id }),
            json!({ "permission": permission, "scope": "All" }),
        )
        .await?;
    }
    Ok(role_id)
}

/// "Refresh now" on a variable attached to a workflow with raised `runAs` permissions
/// (`ProjectOwner` or `CustomRole`) requires the caller to hold the workflow's `runAs`
/// permissions (`RunAsAction::ChangeVariable`), rejecting lower-privileged editors before
/// contacting the identity provider or mutating stored token state.
#[tokio::test]
async fn refresh_now_enforces_workflow_run_as_authority_before_calling_provider() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    provider.answering(
        200,
        json!({ "access_token": FRESH_TOKEN, "token_type": "Bearer", "expires_in": 3600 }),
    );

    let owner_workflow = seed_workflow(&harness.pool, json!({ "runAs": "ProjectOwner" })).await?;
    let owner_var = oauth_variable(
        &harness,
        &token_url,
        json!({ "name": "owner-idp", "workflowId": owner_workflow }),
    )
    .await?;

    let custom_role_id =
        seed_custom_role(&harness.pool, "Incident Lead", &["EditIncident"]).await?;
    let role_workflow = seed_workflow(
        &harness.pool,
        json!({ "runAs": "CustomRole", "runAsCustomRoleId": custom_role_id }),
    )
    .await?;
    let role_var = oauth_variable(
        &harness,
        &token_url,
        json!({ "name": "role-idp", "workflowId": role_workflow }),
    )
    .await?;

    let default_workflow = seed_workflow(&harness.pool, json!({ "runAs": "Default" })).await?;
    let default_var = oauth_variable(
        &harness,
        &token_url,
        json!({ "name": "default-idp", "workflowId": default_workflow }),
    )
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("refresh-now-run-as-signing"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let workflow_admin = signed_in(&resolver, PROJECT, &["WorkflowAdmin"])?;
    let role_holder = signed_in(&resolver, PROJECT, &["WorkflowAdmin", "EditIncident"])?;
    let project_owner = signed_in(&resolver, PROJECT, &["ProjectOwner"])?;

    let mut state = WorkflowState::in_memory(
        "cluster-key",
        Arc::new(InMemoryWorkflowStore::default()),
        Arc::new(InMemoryWorkflowQueue::default()),
        Arc::new(InMemoryBaseModelStore::default()),
    );
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&state.store), Arc::clone(&state.queue));
    engine.oauth_refresher = Arc::new(refresher(&harness, to_this_machine()?));
    state.engine = Arc::new(engine);
    state.auth_resolver = Some(resolver as Arc<dyn AuthResolver>);
    let app = build_router(Arc::new(state));

    // WorkflowAdmin lacks ProjectOwner -> refused before contacting provider.
    let (status, answer) = refresh_now(&app, &owner_var.id, Some(&workflow_admin), PROJECT).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(
        answer["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("Project Owner")),
        "{answer}"
    );
    assert_eq!(provider.heard().len(), 0);
    let kept = stored(&harness, &owner_var).await?;
    assert!(kept.get("oauthAccessToken").is_none_or(Value::is_null));
    assert!(kept.get("oauthLastRefreshError").is_none_or(Value::is_null));

    // WorkflowAdmin lacks the CustomRole's EditIncident permission -> refused before provider.
    let (status, answer) = refresh_now(&app, &role_var.id, Some(&workflow_admin), PROJECT).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(
        answer["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("Incident Lead")),
        "{answer}"
    );
    assert_eq!(provider.heard().len(), 0);
    let kept = stored(&harness, &role_var).await?;
    assert!(kept.get("oauthAccessToken").is_none_or(Value::is_null));

    // Default-scoped workflow variable is still refreshable by WorkflowAdmin.
    let (status, answer) =
        refresh_now(&app, &default_var.id, Some(&workflow_admin), PROJECT).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(provider.heard().len(), 1);

    // Caller holding WorkflowAdmin + EditIncident can refresh the CustomRole workflow's variable.
    let (status, answer) = refresh_now(&app, &role_var.id, Some(&role_holder), PROJECT).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(provider.heard().len(), 2);

    // ProjectOwner can refresh the ProjectOwner workflow's variable.
    let (status, answer) = refresh_now(&app, &owner_var.id, Some(&project_owner), PROJECT).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(provider.heard().len(), 3);
    Ok(())
}

/// "Refresh now" on a project-global OAuth 2.0 variable or a variable belonging to a Default
/// workflow requires an unblocked project-wide variable editor before contacting the identity
/// provider.
#[tokio::test]
async fn refresh_now_refuses_scoped_and_blocked_editors_on_global_and_default_variables(
) -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (provider, token_url) = identity_provider().await?;
    provider.answering(
        200,
        json!({ "access_token": FRESH_TOKEN, "token_type": "Bearer", "expires_in": 3600 }),
    );

    let label_id = seed_table(
        &harness.pool,
        "Label",
        json!({ "projectId": PROJECT, "color": "#000000", "slug": format!("lbl-{}", Uuid::new_v4().simple()) }),
        json!({ "name": "Team A" }),
    )
    .await?;
    let default_workflow = seed_workflow(&harness.pool, json!({ "runAs": "Default" })).await?;
    sqlx::query(
        r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
    )
    .bind(&default_workflow)
    .bind(&label_id)
    .execute(&harness.pool)
    .await?;

    let global_var =
        oauth_variable(&harness, &token_url, json!({ "name": "global-oauth" })).await?;
    let default_var = oauth_variable(
        &harness,
        &token_url,
        json!({ "name": "default-oauth", "workflowId": default_workflow }),
    )
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("refresh-now-default-scope"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let sign = |rows: Vec<UserPermission>| -> Fallible<String> {
        let user = Uuid::new_v4().to_string();
        resolver.set_user_global_permissions(
            &user,
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            &user,
            PROJECT,
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: Some(Uuid::new_v4().to_string()),
            is_master_admin: false,
            exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
        })?;
        Ok(format!("user-token={token}"))
    };

    let scoped_editor = sign(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("ReadWorkflowVariable"),
        UserPermission::allow("EditWorkflowVariable")
            .with_labels([label_id.as_str()])
            .with_scope(PermissionScope::Labels),
    ])?;
    let blocked_editor = sign(vec![
        UserPermission::allow("WorkflowAdmin"),
        UserPermission::block("DeleteMonitor"),
    ])?;
    let wide_var_editor = sign(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("ReadWorkflowVariable"),
        UserPermission::allow("EditWorkflowVariable"),
    ])?;

    let mut state = WorkflowState::in_memory(
        "cluster-key",
        Arc::new(InMemoryWorkflowStore::default()),
        Arc::new(InMemoryWorkflowQueue::default()),
        Arc::new(InMemoryBaseModelStore::default()),
    );
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&state.store), Arc::clone(&state.queue));
    engine.oauth_refresher = Arc::new(refresher(&harness, to_this_machine()?));
    state.engine = Arc::new(engine);
    state.auth_resolver = Some(resolver as Arc<dyn AuthResolver>);
    let app = build_router(Arc::new(state));

    for cookie in [&scoped_editor, &blocked_editor] {
        let (status, answer) = refresh_now(&app, &global_var.id, Some(cookie), PROJECT).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(
            answer["error"],
            json!(ou_workflow::hooks::GLOBAL_VARIABLE_REFUSED_MESSAGE),
            "{answer}"
        );
        let (status, answer) = refresh_now(&app, &default_var.id, Some(cookie), PROJECT).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(
            answer["error"],
            json!(ou_workflow::run_as::DEFAULT_CHANGE_REFUSED_MESSAGE),
            "{answer}"
        );
    }
    assert_eq!(provider.heard().len(), 0);

    // An unblocked project-wide EditWorkflowVariable holder succeeds on both.
    let (status, answer) =
        refresh_now(&app, &global_var.id, Some(&wide_var_editor), PROJECT).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) =
        refresh_now(&app, &default_var.id, Some(&wide_var_editor), PROJECT).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(provider.heard().len(), 2);
    Ok(())
}
