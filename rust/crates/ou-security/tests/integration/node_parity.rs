//! Behaviour pinned to the Node code each middleware ports, and the edges the
//! broad suite in `security_suite.rs` does not reach.

use axum::body::{to_bytes, Body};
use axum::http::{Request, Response, StatusCode};
use axum::middleware::from_fn;
use axum::routing::post;
use axum::Router;
use ou_config::EnvSource;
use ou_security::*;
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `normalizeIpCandidate` (`ClientIp.ts`) answers `null` for anything that is not
/// an IP literal; it never throws, whatever the candidate holds.
#[test]
fn a_candidate_with_text_after_an_ffff_prefix_is_refused_not_a_panic() -> TestResult {
    // "é" is two bytes, so byte 7 falls inside it.
    for candidate in ["::ffffé1", "::fffféé", "\"::ffffé\""] {
        let outcome = std::panic::catch_unwind(|| normalize_ip_candidate(Some(candidate)));
        assert_eq!(outcome.ok(), Some(None), "{candidate:?}");
    }
    // The prefix is still taken off a mapped IPv4 address, in any case.
    assert_eq!(
        normalize_ip_candidate(Some("::FFFF:203.0.113.7")).as_deref(),
        Some("203.0.113.7")
    );
    // An `::ffff:` address that is not a dotted quad stays the IPv6 address it is.
    assert_eq!(
        normalize_ip_candidate(Some("::ffff:abcd")).as_deref(),
        Some("::ffff:abcd")
    );
    Ok(())
}

async fn json_body(
    response: Response<Body>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let bytes = to_bytes(response.into_body(), 1 << 20).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn cluster_key_app(auth: Arc<ClusterKeyAuthorization>) -> Router {
    Router::new()
        .route("/internal", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            auth.clone().authorize_request(req, next)
        }))
}

fn cluster_key_auth(secret: &str) -> Arc<ClusterKeyAuthorization> {
    let store = Arc::new(InMemoryRateLimitStore::new());
    Arc::new(ClusterKeyAuthorization::new(
        Some(secret.to_string()),
        "install-signing-key",
        Arc::new(WrongClusterKeyLimit::new(store)),
        ClientIpResolver::default(),
    ))
}

/// `Response.sendErrorResponse` answers `{ "message": ... }`; every refusal these
/// middlewares port from it says what it says under `message`.
#[tokio::test]
async fn refusals_carry_their_text_under_message_as_send_error_response_does() -> TestResult {
    let app = cluster_key_app(cluster_key_auth("a-long-random-cluster-key"));
    let response = app
        .oneshot(Request::post("/internal").body(Body::empty())?)
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(response).await?,
        serde_json::json!({
            "message": "Cluster key not found. OneUptime's services send it in the \"clusterkey\" request header."
        })
    );

    let limiter = IdentityRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        IdentityRateLimitConfig::default(),
    );
    let mut refusal = None;
    for _ in 0..100 {
        refusal = limiter
            .enforce(
                IdentityRateLimitBucket::Login,
                "someone@example.com",
                "203.0.113.9",
            )
            .await;
        if refusal.is_some() {
            break;
        }
    }
    let refusal = refusal.ok_or("the login limit never refused")?;
    assert_eq!(refusal.status(), StatusCode::TOO_MANY_REQUESTS);
    let body = json_body(refusal).await?;
    assert_eq!(
        body.get("message").and_then(|m| m.as_str()),
        Some(IdentityRateLimitBucket::Login.refusal_messages().0)
    );
    assert!(body.get("error").is_none(), "{body}");
    Ok(())
}

/// `TelemetryIngestionDisabled.ts` reads `DISABLE_TELEMETRY_INGESTION` with
/// `parseBooleanEnvVar` (trimmed, any case, only "true" or "false") and answers a
/// request with `Response.sendEmptySuccessResponse`: `200` and `{}`.
#[tokio::test]
async fn disabled_ingestion_reads_its_switch_as_node_does_and_answers_an_empty_object() -> TestResult
{
    for (raw, disabled) in [
        ("true", true),
        ("TRUE", true),
        (" True ", true),
        ("false", false),
        ("1", false),
        ("yes", false),
        ("", false),
    ] {
        let gate = TelemetryIngestionDisabled::from_env(&EnvSource::from_pairs([(
            "DISABLE_TELEMETRY_INGESTION",
            raw,
        )]));
        assert_eq!(gate.disabled, disabled, "{raw:?}");
    }
    assert!(
        !TelemetryIngestionDisabled::from_env(&EnvSource::from_pairs(Vec::<(&str, &str)>::new()))
            .disabled
    );

    let gate = TelemetryIngestionDisabled::new(true);
    let app = Router::new()
        .route("/otlp/v1/logs", post(|| async { StatusCode::ACCEPTED }))
        .layer(from_fn(move |req, next| gate.handle(req, next)));
    let response = app
        .oneshot(Request::post("/otlp/v1/logs").body(Body::from("{}"))?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_body(response).await?, serde_json::json!({}));
    Ok(())
}

/// `getPresentedClusterKey` (`ClusterKeyAuthorization.ts`) takes the first of
/// `clusterkey` and `x-clusterkey` that holds a value: an empty header is no key.
#[tokio::test]
async fn an_empty_cluster_key_header_is_no_key_and_the_prefixed_one_is_read() -> TestResult {
    let auth = cluster_key_auth("a-long-random-cluster-key");
    let app = cluster_key_app(auth.clone());

    let only_empty = app
        .clone()
        .oneshot(
            Request::post("/internal")
                .header("clusterkey", "")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(only_empty.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(only_empty).await?["message"],
        "Cluster key not found. OneUptime's services send it in the \"clusterkey\" request header."
    );

    let empty_then_prefixed = app
        .oneshot(
            Request::post("/internal")
                .header("clusterkey", "")
                .header("x-clusterkey", auth.expected_wire_key())
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(empty_then_prefixed.status(), StatusCode::OK);

    let mut headers = axum::http::HeaderMap::new();
    headers.insert("clusterkey", axum::http::HeaderValue::from_static(""));
    assert_eq!(
        ClusterKeyAuthorization::presented_cluster_key(&headers),
        None
    );
    Ok(())
}

/// `carriesClusterKeyInUrl` reads the names Express's query parser (`qs`, which
/// Express 4 uses by default) gives a query string, and normalizes them with
/// `toLowerCase` and `/[-_\s]/g`. Each case below was read with qs 6.17.
#[test]
fn a_cluster_key_in_the_url_is_found_under_every_name_express_reads() -> TestResult {
    let carries = |query: &str| -> Result<bool, Box<dyn std::error::Error>> {
        let uri: axum::http::Uri = format!("/internal?{query}").parse()?;
        Ok(ClusterKeyAuthorization::carries_cluster_key_in_url(&uri))
    };
    for named in [
        "clusterkey=1",
        "X-Cluster-Key=1",
        "cluster+key=1",
        "cluster%20key=1",
        "clusterkey[x]=1",
        "clusterkey[a=b]=1",
        "clusterkey[=1",
        "clusterkey%5Bx%5D=1",
        "clusterkey%5bx%5d=1",
        "[clusterkey]=1",
        "%5Bclusterkey%5D=1",
        "[cluster-key][x]=1",
        "x%2Dcluster%5Fkey=1",
        "CLUSTER%E2%84%AAEY=1",
        "cluster%EF%BB%BFkey=1",
        "a=1&clusterkey",
    ] {
        assert!(carries(named)?, "{named}");
    }
    for unnamed in [
        "a=1&b=2",
        "a[clusterkey]=1",
        "[[clusterkey]]=1",
        "clusterkey]=1",
        "[clusterkey=1",
        "clusterkey.x=1",
        "cluster%C2%85key=1",
        "keycluster=1",
    ] {
        assert!(!carries(unnamed)?, "{unnamed}");
    }
    Ok(())
}

fn delegation_claims() -> McpDelegationClaims {
    McpDelegationClaims {
        user_id: "550e8400-e29b-41d4-a716-446655440000".to_string(),
        user_email: "someone@example.com".to_string(),
        user_name: "Someone".to_string(),
        project_id: "6ba7b810-9dad-11d1-80b4-00c04fd430c8".to_string(),
        grant_id: "6ba7b811-9dad-11d1-80b4-00c04fd430c8".to_string(),
        client_id: "client-1".to_string(),
        client_name: "Client".to_string(),
        can_write: false,
    }
}

const NOW_MS: i64 = 1_800_000_000_000;

/// `McpDelegationToken.verify` takes ids `ObjectID.isValidUUID` accepts (the
/// hyphenated form only) and an address `Email.isValid` accepts; `sign` refuses
/// claims its own `verify` would not take back.
#[test]
fn delegation_tokens_hold_only_ids_and_addresses_node_accepts() {
    let sign = |claims: &McpDelegationClaims| {
        sign_mcp_delegation_token(claims, "signing-key", NOW_MS, MCP_DELEGATION_TTL_SECONDS)
    };
    assert!(sign(&delegation_claims()).is_some());
    assert!(sign(&McpDelegationClaims {
        user_id: "550E8400-E29B-41D4-A716-446655440000".to_string(),
        user_email: "First.Last+tag@Sub.Example.COM".to_string(),
        ..delegation_claims()
    })
    .is_some());
    for quoted in ["\"odd@name\"@[192.0.2.1]", "\"a\\\"b\"@c.d", "\"\"@c.d"] {
        let claims = McpDelegationClaims {
            user_email: quoted.to_string(),
            ..delegation_claims()
        };
        assert!(sign(&claims).is_some(), "{quoted:?}");
    }

    for id in [
        "550e8400e29b41d4a716446655440000",
        "{550e8400-e29b-41d4-a716-446655440000}",
        "urn:uuid:550e8400-e29b-41d4-a716-446655440000",
        "550e8400-e29b-41d4-a716-44665544000g",
    ] {
        for claims in [
            McpDelegationClaims {
                user_id: id.to_string(),
                ..delegation_claims()
            },
            McpDelegationClaims {
                project_id: id.to_string(),
                ..delegation_claims()
            },
            McpDelegationClaims {
                grant_id: id.to_string(),
                ..delegation_claims()
            },
        ] {
            assert!(sign(&claims).is_none(), "{claims:?}");
        }
    }
    for email in [
        "a@b..c",
        "a@-b.c",
        "a@b-.c",
        "a@localhost",
        ".a@b.c",
        "a.@b.c",
        "a..b@c.d",
        " a@b.c",
        "a@b.c ",
        "a b@c.d",
        "a@[]",
        "a@[a b]",
        "é@b.c",
        "\"unterminated@b.c",
        "\"bad\\\u{0}\"@b.c",
        "\"\u{0}\"@b.c",
        "",
    ] {
        let claims = McpDelegationClaims {
            user_email: email.to_string(),
            ..delegation_claims()
        };
        assert!(sign(&claims).is_none(), "{email:?}");
    }
    let long_local = format!("{}@example.com", "a".repeat(242));
    assert_eq!(long_local.len(), 254);
    assert!(sign(&McpDelegationClaims {
        user_email: long_local.clone(),
        ..delegation_claims()
    })
    .is_some());
    assert!(sign(&McpDelegationClaims {
        user_email: format!("a{long_local}"),
        ..delegation_claims()
    })
    .is_none());
    let literal = format!("a@[{}]", "1".repeat(65));
    assert!(sign(&McpDelegationClaims {
        user_email: literal,
        ..delegation_claims()
    })
    .is_none());
}

#[derive(Debug)]
struct Blocks {
    user: bool,
    project: bool,
}

#[async_trait::async_trait]
impl McpDelegationPolicyCheck for Blocks {
    async fn is_user_blocked(&self, _user_id: &str) -> bool {
        self.user
    }
    async fn is_project_blocked(&self, _project_id: &str) -> bool {
        self.project
    }
    async fn is_project_member(&self, _user_id: &str, _project_id: &str) -> bool {
        true
    }
}

/// `McpDelegationAuthorization.authorize` refuses a blocked user with
/// `ExceptionMessages.UserBlocked` (401) and a blocked project with
/// `ProjectBlockedException` (403, `ExceptionMessages.ProjectBlocked`).
#[tokio::test]
async fn blocked_users_and_projects_are_refused_in_nodes_words() -> TestResult {
    let token = sign_mcp_delegation_token(
        &delegation_claims(),
        "signing-key",
        i64::try_from(SystemClock.now_ms())?,
        MCP_DELEGATION_TTL_SECONDS,
    )
    .ok_or("unsigned")?;
    for (blocks, status, message) in [
        (
            Blocks {
                user: true,
                project: false,
            },
            StatusCode::UNAUTHORIZED,
            "Your account has been blocked. Please contact your administrator.",
        ),
        (
            Blocks {
                user: false,
                project: true,
            },
            StatusCode::FORBIDDEN,
            "This project has been blocked. Please contact your administrator.",
        ),
    ] {
        let auth = Arc::new(McpDelegationAuthorization::new(
            true,
            "signing-key",
            Arc::new(blocks),
        ));
        let app = Router::new()
            .route("/api", post(|| async { StatusCode::OK }))
            .layer(from_fn(move |req, next| {
                auth.clone().authorize_request(req, next)
            }));
        let response = app
            .oneshot(
                Request::post("/api")
                    .header(MCP_DELEGATION_HEADER, &token)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), status);
        assert_eq!(json_body(response).await?["message"], message);
    }
    Ok(())
}

/// `McpOAuthRateLimit.resolveCredentialKey` reads `Authorization` with
/// `/^Bearer\s+(.+)$/i` and trims the token, so every spelling of one bearer token
/// is billed to one key, the key its `x-api-key` would be billed to.
#[test]
fn every_spelling_of_one_bearer_token_is_one_credential_key() -> TestResult {
    let key_of = |name: &'static str, value: &'static str| {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(name, axum::http::HeaderValue::from_static(value));
        McpOAuthRateLimit::resolve_credential_key(&headers)
    };
    let expected = key_of("x-api-key", "token-1").ok_or("no key")?;
    assert_eq!(expected.len(), 32);
    for value in [
        "Bearer token-1",
        "bearer token-1",
        "Bearer\ttoken-1",
        "BEARER \t token-1",
    ] {
        assert_eq!(
            key_of("authorization", value).as_deref(),
            Some(expected.as_str()),
            "{value:?}"
        );
    }
    assert_eq!(
        key_of("apikey", " token-1 ").as_deref(),
        Some(expected.as_str())
    );
    // Not a bearer token: the header as it is.
    assert_ne!(
        key_of("authorization", "Bearertoken-1"),
        Some(expected.clone())
    );
    assert_eq!(
        key_of("authorization", "Bearer"),
        key_of("x-api-key", "Bearer")
    );
    assert_eq!(
        key_of("authorization", "Basic dXNlcg=="),
        key_of("x-api-key", "Basic dXNlcg==")
    );
    assert_eq!(key_of("authorization", "   "), None);
    assert_eq!(
        McpOAuthRateLimit::resolve_credential_key(&axum::http::HeaderMap::new()),
        None
    );
    Ok(())
}

/// `ObjectID.isValidUUID` takes only the hyphenated spelling, so Node counts a
/// form, dashboard, status page, verification item or user under one key, and
/// every other spelling in the one "invalid" bucket.
#[test]
fn a_resource_is_counted_under_its_hyphenated_id_alone() {
    let id = uuid::Uuid::new_v4();
    let hyphenated = id.hyphenated().to_string().to_uppercase();
    let canonical = id.hyphenated().to_string();
    assert_eq!(
        FormRateLimit::resolve_form_key(Some(&hyphenated)),
        format!("k:{canonical}")
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_dashboard_key(Some(&hyphenated)),
        format!("id:{canonical}")
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_status_page_key(Some(&hyphenated)),
        format!("id:{canonical}")
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_item_key(Some(&hyphenated)),
        canonical
    );
    assert_eq!(
        resolve_subscriber_notification_user_key(Some(&canonical)),
        canonical
    );

    for other in [
        id.simple().to_string(),
        id.braced().to_string(),
        id.urn().to_string(),
    ] {
        assert_eq!(FormRateLimit::resolve_form_key(Some(&other)), "invalid");
        // None of them holds a dot, so none is a dashboard's domain either.
        assert_eq!(
            PublicDashboardRateLimit::resolve_dashboard_key(Some(&other)),
            "invalid"
        );
        assert_eq!(
            PublicDashboardRateLimit::resolve_status_page_key(Some(&other)),
            "invalid"
        );
        assert_eq!(
            VerificationCodeRateLimit::resolve_item_key(Some(&other)),
            "invalid"
        );
        assert_eq!(
            resolve_subscriber_notification_user_key(Some(&other)),
            "invalid"
        );
    }
}

/// Node trims with JavaScript's `trim()`, lowercases with `toLowerCase()` and cuts
/// a key segment at 64 UTF-16 code units. These are the keys Node gives (checked
/// against Node itself); the counters are shared, so Rust must give the same ones.
#[test]
fn rate_limit_keys_are_spelled_as_node_spells_them() {
    let account = |email: &str| {
        IdentityRateLimit::resolve_account_key(&serde_json::json!({ "email": email }))
    };
    // The Kelvin sign lowercases to "k".
    assert_eq!(account("\u{212A}ATE@Example.com"), "kate@example.com");
    // trim() takes off the byte-order mark but not U+0085.
    assert_eq!(
        account("\u{FEFF} kate@example.com \u{85}"),
        "kate@example.com__"
    );
    // "İ" lowercases to "i" and a combining dot.
    assert_eq!(account("\u{130}@x.io"), "i_@x.io");
    // An emoji is two code units: two "_", and the cut falls after 32 of them.
    assert_eq!(
        sanitize_key_segment(&"\u{1F600}".repeat(40), true),
        "_".repeat(64)
    );
    assert_eq!(
        FormRateLimit::resolve_custom_domain_key(Some("\u{212A}.Example.com")),
        "d:k.example.com"
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_channel_key(" /User-\u{212A}ey ", Some(" ABC ")),
        "add_user-key:abc"
    );

    let id = "11111111-2222-3333-4444-555555555555";
    let with_bom = format!("\u{FEFF}{id}");
    let with_nel = format!("{id}\u{85}");
    assert_eq!(
        FormRateLimit::resolve_form_key(Some(&with_bom)),
        format!("k:{id}")
    );
    assert_eq!(FormRateLimit::resolve_form_key(Some(&with_nel)), "invalid");
    assert_eq!(
        PublicDashboardRateLimit::resolve_dashboard_key(Some(&with_bom)),
        format!("id:{id}")
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_status_page_key(Some(&with_bom)),
        format!("id:{id}")
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_status_page_key(Some(&with_nel)),
        "invalid"
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_item_key(Some(&with_bom)),
        id
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_item_key(Some(&with_nel)),
        "invalid"
    );
    let token = "A".repeat(43);
    assert_eq!(
        OnCallCalendarFeedRateLimit::resolve_token_key(Some(&format!("\u{FEFF}{token}"))),
        OnCallCalendarFeedRateLimit::resolve_token_key(Some(&token))
    );
    assert_eq!(
        OnCallCalendarFeedRateLimit::resolve_token_key(Some(&format!("{token}\u{85}"))),
        "invalid"
    );
}

/// `resolveAccountKey` reads `data?.["email"] ?? body?.["email"]`, and `??` falls
/// through on null as on a missing field.
#[test]
fn a_null_data_email_falls_through_to_the_top_level_one() {
    let key = |body: serde_json::Value| IdentityRateLimit::resolve_account_key(&body);
    assert_eq!(
        key(serde_json::json!({ "data": { "email": null }, "email": "Kate@Example.com" })),
        "kate@example.com"
    );
    assert_eq!(
        key(serde_json::json!({ "data": { "email": null } })),
        "none"
    );
    // Any other value, even one that is no address, is the one read.
    assert_eq!(
        key(serde_json::json!({ "data": { "email": "" }, "email": "kate@example.com" })),
        "none"
    );
    assert_eq!(
        key(serde_json::json!({ "data": { "email": 7 }, "email": "kate@example.com" })),
        "none"
    );
}

/// `CaptchaEnabled` is `parseBooleanEnvVar("CAPTCHA_ENABLED", false)`: only `true`
/// or `false`, in any case, count; `1` and `yes` keep the default, off.
#[tokio::test]
async fn captcha_is_switched_on_only_by_true() -> TestResult {
    let verifier = |raw: &str| {
        CaptchaVerifier::from_env(&EnvSource::from_pairs([
            ("CAPTCHA_ENABLED", raw),
            ("CAPTCHA_SECRET_KEY", "hcaptcha-secret"),
        ]))
    };
    for on in ["true", " TRUE ", "True"] {
        assert!(verifier(on).is_enabled(), "{on:?}");
    }
    for off in ["1", "yes", "on", "false", ""] {
        let off_verifier = verifier(off);
        assert!(!off_verifier.is_enabled(), "{off:?}");
        // Off, a request needs no token at all.
        assert_eq!(off_verifier.verify(None, None).await, Ok(()));
    }
    Ok(())
}

/// `TrustedProxyHops` is `parseNumberEnvVar("TRUSTED_PROXY_HOPS", 1, { min: 0,
/// isInteger: true })`: whatever whole number from 0 up `Number()` reads, with no
/// ceiling, and the default, 1, for anything else. Each answer here is Node's.
#[test]
fn trusted_proxy_hops_are_read_as_node_reads_them() {
    let hops = |raw: &str| {
        ClientIpResolver::from_env(&EnvSource::from_pairs([("TRUSTED_PROXY_HOPS", raw)]))
            .trusted_proxy_hops
    };
    for (raw, expected) in [
        ("2", 2),
        (" 3 ", 3),
        ("\u{a0}2\u{a0}", 2),
        ("2.0", 2),
        ("2e0", 2),
        ("1e1", 10),
        (".5e1", 5),
        ("1.", 1),
        ("+2", 2),
        ("00012", 12),
        ("0x2", 2),
        ("0X1F", 31),
        ("0o7", 7),
        ("0b11", 3),
        ("150", 150),
        ("0", 0),
        ("-0", 0),
        ("0.0e5", 0),
        ("9007199254740991", 9_007_199_254_740_991),
    ] {
        assert_eq!(hops(raw), expected, "{raw:?}");
    }
    for refused in [
        "",
        "  ",
        "-1",
        "1.5",
        "5e-1",
        "abc",
        "1_0",
        "0x",
        "0x+1",
        "-0x2",
        "0xg",
        "Infinity",
        "1e400",
        "NaN",
        "9007199254740992",
        "0x20000000000000",
        "0x10000000000000000",
    ] {
        assert_eq!(hops(refused), DEFAULT_TRUSTED_PROXY_HOPS, "{refused:?}");
    }
    // Unset is the default too.
    assert_eq!(
        ClientIpResolver::from_env(&EnvSource::from_pairs(Vec::<(&str, &str)>::new()))
            .trusted_proxy_hops,
        DEFAULT_TRUSTED_PROXY_HOPS
    );
}

/// `getRefusalMessages` answers a re-authentication refusal with
/// `REAUTHENTICATION_MESSAGES`, whose text is also the key the UI translates by.
#[test]
fn a_reauthentication_refusal_says_what_node_says() {
    assert_eq!(
        IdentityRateLimitBucket::Reauthentication.refusal_messages(),
        (
            "Too many attempts to confirm it's you. Try again in a few minutes.",
            "We could not confirm it's you right now. Try again in a minute.",
        )
    );
}

/// A gzip body's refusals say what `RequestBodyRefusal.ts` says: the limit as
/// `describeBodyLimit` writes it (or `tooLargeForOneUptime` at the App's own
/// 50 MiB), the ceiling a JSON body passed with `en-US` digit grouping, and
/// `notInflated`. Each expected text is what Node's functions return.
#[test]
fn gzip_refusals_are_worded_as_node_words_them() {
    let too_large = |limit: usize| GzipBodyError::TooLarge { limit }.to_string();
    let route = |size: &str| {
        format!(
            "What was sent is larger than the {size} OneUptime takes in one request to this address, so this did not finish. Try again with less at once."
        )
    };
    for (limit, size) in [
        (1_048_576, "1\u{a0}MB"),
        (1_100_000, "1\u{a0}MB"),
        (1_101_005, "1.1\u{a0}MB"),
        (1_572_864, "1.5\u{a0}MB"),
        (52_428_799, "50\u{a0}MB"),
        (65_536, "64\u{a0}KB"),
        (1_536, "2\u{a0}KB"),
        (1_535, "1\u{a0}KB"),
        (512, "1\u{a0}KB"),
        (100, "1\u{a0}KB"),
    ] {
        assert_eq!(too_large(limit), route(size), "{limit}");
    }
    assert_eq!(
        too_large(LARGE_REQUEST_BODY_BYTES),
        "What was sent is larger than the 50 MB OneUptime takes in one request, so this did not finish. Try again with less at once, such as a smaller file."
    );
    let too_many = |passed: JsonElementLimit, limit: usize| {
        GzipBodyError::TooManyJsonValues { passed, limit }.to_string()
    };
    assert_eq!(
        too_many(JsonElementLimit::Values, 100_000),
        "The request body holds more than 100,000 JSON values (objects, arrays, strings and numbers), the most OneUptime reads in one request to this address, so this did not finish. Send less in each request."
    );
    assert_eq!(
        too_many(JsonElementLimit::ObjectsArraysAndStrings, 1_000_000),
        "The request body holds more than 1,000,000 JSON objects, arrays and strings, the most OneUptime reads in one request to this address, so this did not finish. Send less in each request."
    );
    assert_eq!(
        too_many(JsonElementLimit::Values, 4),
        "The request body holds more than 4 JSON values (objects, arrays, strings and numbers), the most OneUptime reads in one request to this address, so this did not finish. Send less in each request."
    );
    assert_eq!(
        GzipBodyError::CorruptGzip.to_string(),
        "The request body is not the gzip or deflate data its Content-Encoding header says it is, so this did not finish. Compress the body as the header says, or send it uncompressed without the header."
    );
}

/// `isCloudEventsValidation` asks only whether each header was sent: Node's
/// parser hands an empty value over as `""` and a repeated one joined, and neither
/// is `null`.
#[test]
fn a_cloud_events_handshake_is_told_by_which_headers_were_sent() -> TestResult {
    use axum::http::{HeaderMap, HeaderValue, Method};
    let headers =
        |pairs: &[(&'static str, &'static str)]| -> Result<HeaderMap, Box<dyn std::error::Error>> {
            let mut map = HeaderMap::new();
            for (name, value) in pairs {
                map.append(*name, HeaderValue::from_str(value)?);
            }
            Ok(map)
        };
    let handshake = |map: &HeaderMap| CorsConfig::is_cloud_events_validation(&Method::OPTIONS, map);

    assert!(handshake(&headers(&[("webhook-request-origin", "")])?));
    assert!(handshake(&headers(&[
        ("webhook-request-origin", "a.example"),
        ("webhook-request-origin", "b.example"),
    ])?));
    assert!(!handshake(&headers(&[
        ("webhook-request-origin", "a.example"),
        ("access-control-request-method", ""),
    ])?));
    assert!(!handshake(&headers(&[
        ("webhook-request-origin", "a.example"),
        ("access-control-request-method", "POST"),
        ("access-control-request-method", "GET"),
    ])?));
    assert!(!CorsConfig::is_cloud_events_validation(
        &Method::GET,
        &headers(&[("webhook-request-origin", "a.example")])?
    ));
    Ok(())
}

/// Node reads a multipart body with a byte limit before busboy sees it, then
/// answers busboy's malformed-body errors with `multipartMalformed` and a body over
/// the limit as any other body over it; busboy reads a field that is not UTF-8
/// with U+FFFD in place of what it cannot read.
#[tokio::test]
async fn multipart_bodies_are_read_and_refused_as_node_does() -> TestResult {
    let malformed = "The request body is not the multipart form its Content-Type header says it is, so this did not finish. Check the body and the boundary its Content-Type names, then send the request again.";
    let parser = MultipartFormData::new(MultipartLimits {
        max_body_bytes: 1_048_576,
        ..MultipartLimits::default()
    });
    let app = Router::new()
        .route("/upload", post(|| async { "read" }))
        .layer(from_fn(move |req, next| parser.handle(req, next)));
    let send = |content_type: &'static str, body: Vec<u8>| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(
                    Request::post("/upload")
                        .header("content-type", content_type)
                        .body(Body::from(body))?,
                )
                .await?;
            let status = response.status();
            Ok::<_, Box<dyn std::error::Error>>((status, json_body(response).await?))
        }
    };

    let (status, body) = send("multipart/form-data", b"--x\r\n".to_vec()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, serde_json::json!({ "error": malformed }));

    // A form that reads, and a body that is no form at all, reach the route.
    for (content_type, body) in [
        (
            "multipart/form-data; boundary=x",
            b"--x\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nb\r\n--x--\r\n".to_vec(),
        ),
        ("application/json", b"{}".to_vec()),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/upload")
                    .header("content-type", content_type)
                    .body(Body::from(body))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK, "{content_type}");
    }

    let (status, body) = send("multipart/form-data; boundary=x", vec![b'a'; 1_048_577]).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        body,
        serde_json::json!({ "error": "What was sent is larger than the 1\u{a0}MB OneUptime takes in one request to this address, so this did not finish. Try again with less at once." })
    );
    assert_eq!(
        MultipartError::TooLarge {
            limit: LARGE_REQUEST_BODY_BYTES
        }
        .to_string(),
        "What was sent is larger than the 50 MB OneUptime takes in one request, so this did not finish. Try again with less at once, such as a smaller file."
    );

    // The limit is met before the boundary is looked for.
    let small = MultipartFormData::new(MultipartLimits {
        max_body_bytes: 4,
        ..MultipartLimits::default()
    });
    assert_eq!(
        small.parse(Some("multipart/form-data"), b"more than four"),
        Err(MultipartError::TooLarge { limit: 4 })
    );

    let mut latin1 = b"--x\r\nContent-Disposition: form-data; name=\"city\"\r\n\r\nM".to_vec();
    latin1.extend_from_slice(&[0xfc]);
    latin1.extend_from_slice(b"nchen\r\n--x--\r\n");
    let parsed =
        MultipartFormData::default().parse(Some("multipart/form-data; boundary=x"), &latin1)?;
    assert_eq!(
        parsed.fields,
        vec![MultipartField {
            name: "city".to_string(),
            value: "M\u{FFFD}nchen".to_string(),
        }]
    );
    Ok(())
}

/// Node lets each MCP OAuth route refuse in its own words
/// (`McpOAuthRateLimit.getMiddleware`'s `onRejected`): the authorization page in
/// plain text, the OAuth back-channel as an OAuth error, consent as the API does,
/// the MCP endpoint as JSON-RPC; each `429` carries `Retry-After`.
#[tokio::test]
async fn each_mcp_oauth_route_refuses_in_its_own_words() -> TestResult {
    let limiter = McpOAuthRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        McpOAuthRateLimitConfig::from_env(&EnvSource::from_pairs([(
            "MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW",
            "1",
        )])),
    );
    let too_many = "Too many requests. Please try again later.";
    let oauth = serde_json::json!({ "error": "too_many_requests", "error_description": too_many });
    for (bucket, content_type, body, no_store) in [
        (
            McpOAuthRateLimitBucket::Authorize,
            "text/plain; charset=utf-8",
            None,
            true,
        ),
        (
            McpOAuthRateLimitBucket::Token,
            "application/json",
            Some(oauth.clone()),
            true,
        ),
        (
            McpOAuthRateLimitBucket::Register,
            "application/json",
            Some(oauth.clone()),
            true,
        ),
        (
            McpOAuthRateLimitBucket::Revoke,
            "application/json",
            Some(oauth),
            true,
        ),
        (
            McpOAuthRateLimitBucket::Consent,
            "application/json",
            Some(serde_json::json!({ "message": too_many })),
            false,
        ),
        (
            McpOAuthRateLimitBucket::McpRequest,
            "application/json",
            Some(serde_json::json!({
                "jsonrpc": "2.0",
                "error": { "code": -32000, "message": "Too many MCP requests. Please try again later." },
                "id": null,
            })),
            false,
        ),
    ] {
        let refusal = loop {
            if let Some(refusal) = limiter.enforce(bucket, "203.0.113.5", None).await {
                break refusal;
            }
        };
        assert_eq!(
            refusal.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "{bucket:?}"
        );
        let header = |name: &str| {
            refusal
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        assert_eq!(
            header("content-type").as_deref(),
            Some(content_type),
            "{bucket:?}"
        );
        assert!(
            header("retry-after").is_some_and(|secs| secs != "0"),
            "{bucket:?}"
        );
        assert_eq!(
            (header("cache-control"), header("pragma")),
            if no_store {
                (Some("no-store".to_string()), Some("no-cache".to_string()))
            } else {
                (None, None)
            },
            "{bucket:?}"
        );
        let bytes = to_bytes(refusal.into_body(), 1 << 20).await?;
        match body {
            Some(json) => assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes)?, json),
            None => assert_eq!(&bytes[..], too_many.as_bytes()),
        }
    }
    Ok(())
}

/// Slack's `url_verification` is let through again without a replay claim when
/// the body Node's parsers read says so (`req.body?.["type"]`): JSON under
/// `application/json`, the extended (qs) form parser under
/// `application/x-www-form-urlencoded`. A body no parser reads has no `type`,
/// and qs makes a `type` sent twice an array.
#[tokio::test]
async fn a_slack_url_verification_is_read_from_the_body_nodes_parsers_read() -> TestResult {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(1_700_000_000_000));
    let ts = "1700000000";
    let delivered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut cases = 0;
    for (content_type, body, repeated_is_delivered) in [
        (
            "application/json",
            r#"{"type":"url_verification","challenge":"c"}"#,
            true,
        ),
        (
            "Application/JSON; charset=utf-8",
            r#"{"type":"url_verification"}"#,
            true,
        ),
        (
            "application/x-www-form-urlencoded",
            "type=url_verification&challenge=c",
            true,
        ),
        (
            "application/x-www-form-urlencoded",
            "typ%65=url%5Fverification",
            true,
        ),
        (
            "application/x-www-form-urlencoded",
            "type=url_verification&type=url_verification",
            false,
        ),
        (
            "application/x-www-form-urlencoded",
            "type[]=url_verification",
            false,
        ),
        ("text/plain", r#"{"type":"url_verification"}"#, false),
        ("application/json", r#"["type","url_verification"]"#, false),
    ] {
        let replay_store = Arc::new(InMemoryRateLimitStore::with_clock(clock.clone()));
        let slack = Arc::new(
            SlackAuthorization::new(Some("slack-secret".to_string()), replay_store)
                .with_clock(clock.clone()),
        );
        let hits = delivered.clone();
        let app = Router::new()
            .route(
                "/slack/events",
                post(move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        "delivered"
                    }
                }),
            )
            .layer(from_fn(move |req, next| {
                slack.clone().authorize_request(req, next)
            }));
        let signature =
            SlackAuthorization::sign_body("slack-secret", 1_700_000_000, body.as_bytes());
        let before = delivered.load(std::sync::atomic::Ordering::SeqCst);
        for _ in 0..2 {
            let response = app
                .clone()
                .oneshot(
                    Request::post("/slack/events")
                        .header("content-type", content_type)
                        .header("x-slack-request-timestamp", ts)
                        .header("x-slack-signature", &signature)
                        .body(Body::from(body))?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::OK, "{content_type} {body}");
        }
        let times = delivered.load(std::sync::atomic::Ordering::SeqCst) - before;
        assert_eq!(
            times,
            if repeated_is_delivered { 2 } else { 1 },
            "{content_type} {body}"
        );
        cases += 1;
    }
    assert_eq!(cases, 8);
    Ok(())
}

/// Node inflates a body when its `Content-Encoding`, every value joined with
/// `", "`, *includes* `gzip` (`isGzip` in `AppBodyParsers.ts`), case and all.
#[tokio::test]
async fn a_body_is_inflated_when_its_encoding_includes_gzip_as_node_reads_it() -> TestResult {
    use std::io::Write as _;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(br#"{"inflated":true}"#)?;
    let compressed = encoder.finish()?;

    let guard = GzipRequestBody::default();
    let app = Router::new()
        .route(
            "/ingest",
            post(|body: axum::body::Bytes| async move { body }),
        )
        .layer(from_fn(move |req, next| guard.handle(req, next)));
    for (encodings, inflated) in [
        (&["gzip"][..], true),
        (&["x-gzip"][..], true),
        (&["gzip, br"][..], true),
        (&[" gzip "][..], true),
        (&["br", "gzip"][..], true),
        (&["GZIP"][..], false),
        (&["Gzip"][..], false),
        (&["br"][..], false),
        (&["deflate", "identity"][..], false),
    ] {
        let mut request = Request::post("/ingest").header("content-type", "application/json");
        for encoding in encodings {
            request = request.header("content-encoding", *encoding);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(compressed.clone()))?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK, "{encodings:?}");
        let seen = to_bytes(response.into_body(), 1 << 20).await?;
        if inflated {
            assert_eq!(&seen[..], br#"{"inflated":true}"#, "{encodings:?}");
        } else {
            assert_eq!(&seen[..], &compressed[..], "{encodings:?}");
        }
    }
    Ok(())
}

/// body-parser unpacks a body whose `Content-Encoding` is the one word `deflate`, in any case,
/// and refuses one that is not what the word says. A route reads it with its own length, held to
/// the route's limit as any other. (Each answer but the last is body-parser 1.20.9's own.)
#[tokio::test]
async fn a_body_is_unpacked_when_its_encoding_is_deflate_as_body_parser_reads_it() -> TestResult {
    use flate2::{write::DeflateEncoder, write::ZlibEncoder, Compression};
    use std::io::Write as _;
    let json = br#"{"state":"alerting"}"#;
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::default());
    packed.write_all(json)?;
    let packed = packed.finish()?;
    let mut bare = DeflateEncoder::new(Vec::new(), Compression::default());
    bare.write_all(json)?;
    let bare = bare.finish()?;
    let mut large = ZlibEncoder::new(Vec::new(), Compression::default());
    large.write_all(&[b' '; 2048])?;
    let large = large.finish()?;

    let guard = GzipRequestBody::new(RequestBodyLimit {
        bytes: 1024,
        ..RequestBodyLimit::ordinary()
    });
    let app = Router::new()
        .route(
            "/hook",
            post(
                |headers: axum::http::HeaderMap, body: axum::body::Bytes| async move {
                    let length = headers.get("content-length").cloned();
                    let encoding = headers.get("content-encoding").cloned();
                    format!("{length:?} {encoding:?} {}", String::from_utf8_lossy(&body))
                },
            ),
        )
        .layer(from_fn(move |req, next| guard.handle(req, next)));
    let read = format!(
        "Some(\"{}\") None {}",
        json.len(),
        String::from_utf8_lossy(json)
    );
    let not_deflate = "The request body is not the gzip or deflate data its Content-Encoding header says it is, so this did not finish.";
    let too_large = "What was sent is larger than the 1\u{a0}KB OneUptime takes in one request";
    for (encoding, body, status, expected) in [
        ("deflate", packed.as_slice(), 200, read.as_str()),
        ("Deflate", &packed, 200, &read),
        ("deflate", &bare, 400, not_deflate),
        ("deflate", &packed[..packed.len() - 1], 400, not_deflate),
        ("deflate", &large, 413, too_large),
    ] {
        let request = Request::post("/hook")
            .header("content-type", "application/json")
            .header("content-encoding", encoding)
            .body(Body::from(body.to_vec()))?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status().as_u16(), status, "{encoding} {body:?}");
        let answer = String::from_utf8(to_bytes(response.into_body(), 1 << 20).await?.to_vec())?;
        assert!(answer.contains(expected), "{encoding} {body:?}: {answer}");
    }
    Ok(())
}

/// Node's HTTP parser keeps a request's first `Content-Type` and drops the
/// rest, so `SameOriginRequest.isJsonContentType` reads only the first.
#[test]
fn only_the_first_content_type_is_read_as_node_keeps_it() -> TestResult {
    use axum::http::{HeaderMap, HeaderValue};
    let headers = |values: &[&'static str]| {
        let mut map = HeaderMap::new();
        for value in values {
            map.append("content-type", HeaderValue::from_static(value));
        }
        map
    };
    assert!(SameOriginRequest::is_json_content_type(&headers(&[
        "application/json",
        "text/plain",
    ])));
    assert!(SameOriginRequest::is_json_content_type(&headers(&[
        " Application/JSON ; charset=utf-8",
        "application/json",
    ])));
    assert!(!SameOriginRequest::is_json_content_type(&headers(&[
        "text/plain",
        "application/json",
    ])));
    assert!(!SameOriginRequest::is_json_content_type(&headers(&[])));
    Ok(())
}

/// Node gives the fallback policy only to the index document a status page
/// renders (`applyStatusPageContentSecurityPolicy`, called from
/// `getVariablesToRenderIndexPage`), never to its feed, `llms.txt` or assets.
#[tokio::test]
async fn only_a_rendered_status_page_document_carries_the_fallback_policy() -> TestResult {
    use axum::http::HeaderMap;
    use axum::response::IntoResponse as _;
    use axum::routing::get;
    let app = Router::new()
        .route(
            "/status-page/{id}",
            get(|| async {
                let mut document = "<html></html>".into_response();
                document.extensions_mut().insert(StatusPageIndexDocument);
                document
            }),
        )
        .route("/status-page/{id}/rss", get(|| async { "<rss/>" }))
        .route("/status-page/{id}/llms.txt", get(|| async { "llms" }))
        .route("/status-page/dist/{asset}", get(|| async { "asset" }))
        .layer(from_fn(StatusPageContentSecurityPolicy::handle));
    for (path, has_policy) in [
        ("/status-page/abc", true),
        ("/status-page/abc/rss", false),
        ("/status-page/abc/llms.txt", false),
        ("/status-page/dist/app.js", false),
    ] {
        let response = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty())?)
            .await?;
        assert_eq!(
            response.headers().get("content-security-policy").is_some(),
            has_policy,
            "{path}"
        );
    }

    // A renderer that sets its headers itself calls Node's function.
    let mut headers = HeaderMap::new();
    StatusPageContentSecurityPolicy::apply("/status-page/abc", &mut headers);
    assert_eq!(
        headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some(STATUS_PAGE_FALLBACK_CSP)
    );
    let mut elsewhere = HeaderMap::new();
    StatusPageContentSecurityPolicy::apply("/dashboard", &mut elsewhere);
    assert!(elsewhere.is_empty());
    Ok(())
}

/// What is logged while `read` runs, one line for each event, as a plain
/// subscriber writes it.
fn logged_while(read: impl FnOnce()) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    #[derive(Clone, Default)]
    struct Lines(Arc<parking_lot::Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .finish();
    tracing::subscriber::with_default(subscriber, read);
    let text = String::from_utf8(lines.0.lock().clone())?;
    Ok(text.lines().map(|line| line.trim().to_string()).collect())
}

/// `parseBooleanEnvVar` refuses a `CAPTCHA_ENABLED` it cannot read with
/// `refuseEnvValue`'s warning, once for each value, and says nothing of `true`,
/// `false` or a blank setting.
#[test]
fn a_captcha_setting_node_cannot_read_is_warned_of_in_nodes_words() -> TestResult {
    let read = |raw: &'static str| {
        logged_while(|| {
            CaptchaVerifier::from_env(&EnvSource::from_pairs([("CAPTCHA_ENABLED", raw)]));
        })
    };
    assert_eq!(
        read("Yes")?,
        [
            "WARN Invalid environment variable CAPTCHA_ENABLED=\"Yes\" (expected true or false). \
             Falling back to default false. Set CAPTCHA_ENABLED=true or CAPTCHA_ENABLED=false."
        ]
    );
    // The value is quoted as it was set, spaces and all.
    assert_eq!(
        read(" 1 ")?,
        [
            "WARN Invalid environment variable CAPTCHA_ENABLED=\" 1 \" (expected true or false). \
             Falling back to default false. Set CAPTCHA_ENABLED=true or CAPTCHA_ENABLED=false."
        ]
    );
    // Read again, the same value is not warned of again.
    assert!(read("Yes")?.is_empty());
    for quiet in ["true", " FALSE ", "", " "] {
        assert!(read(quiet)?.is_empty(), "{quiet:?}");
    }
    Ok(())
}

/// `parseNumberEnvVar("TRUSTED_PROXY_HOPS", 1, { min: 0, isInteger: true })`
/// refuses a value it cannot read with `refuseEnvValue`'s warning, saying why.
#[test]
fn a_trusted_proxy_hops_setting_node_cannot_read_is_warned_of_in_nodes_words() -> TestResult {
    let read = |raw: &'static str| {
        logged_while(|| {
            ClientIpResolver::from_env(&EnvSource::from_pairs([("TRUSTED_PROXY_HOPS", raw)]));
        })
    };
    for (raw, reason) in [
        ("-2", "must be at least 0"),
        ("2.5", "expected a whole number"),
        (" two ", "expected a whole number"),
        ("9007199254740993", "expected a whole number"),
    ] {
        assert_eq!(
            read(raw)?,
            [format!(
                "WARN Invalid environment variable TRUSTED_PROXY_HOPS=\"{raw}\" ({reason}). \
                 Falling back to default 1."
            )],
            "{raw:?}"
        );
    }
    for quiet in ["2", "0", "-0", "0x2", "", " "] {
        assert!(read(quiet)?.is_empty(), "{quiet:?}");
    }
    Ok(())
}

/// `ORDINARY_REQUEST_BODY_LIMIT` takes `REQUEST_BODY_MAX_BYTES` and
/// `REQUEST_BODY_MAX_JSON_VALUES` as `parseClampedIntegerFromEnv` reads them: a
/// whole number above 0, held to 50 MiB and a million values, and the default,
/// with Node's warning, for anything else.
#[test]
fn the_ordinary_body_limit_takes_nodes_request_body_overrides() -> TestResult {
    let limit = |bytes: &'static str, values: &'static str| {
        RequestBodyLimit::ordinary_from_env(&EnvSource::from_pairs([
            ("REQUEST_BODY_MAX_BYTES", bytes),
            ("REQUEST_BODY_MAX_JSON_VALUES", values),
        ]))
    };
    let raised = limit("4194304", "250000");
    assert_eq!(
        raised,
        RequestBodyLimit {
            bytes: 4 * 1024 * 1024,
            values: 250_000,
            objects_arrays_and_strings: 250_000,
        }
    );
    // Lowered, and read as Number() reads it.
    assert_eq!(limit("0x400", "1e3").bytes, 1024);
    assert_eq!(limit("0x400", "1e3").values, 1000);
    // Held to what a large route takes.
    let ceiling = limit("999999999999", "5000000");
    assert_eq!(ceiling.bytes, LARGE_REQUEST_BODY_BYTES);
    assert_eq!(ceiling.values, LARGE_REQUEST_BODY_JSON_VALUES);
    assert_eq!(
        ceiling.objects_arrays_and_strings,
        LARGE_REQUEST_BODY_JSON_VALUES
    );
    // Unset or blank is the default, said nothing of.
    assert_eq!(
        RequestBodyLimit::ordinary_from_env(&EnvSource::new()),
        RequestBodyLimit::ordinary()
    );
    assert!(logged_while(|| {
        assert_eq!(limit(" ", ""), RequestBodyLimit::ordinary());
    })?
    .is_empty());
    // Anything else is the default too, with Node's warning.
    let mut refused = RequestBodyLimit::ordinary();
    let lines = logged_while(|| refused = limit("0", "-7"))?;
    assert_eq!(refused, RequestBodyLimit::ordinary());
    assert_eq!(
        lines,
        [
            "WARN Invalid environment variable REQUEST_BODY_MAX_BYTES=\"0\" \
             (must be more than 0). Falling back to default 1048576.",
            "WARN Invalid environment variable REQUEST_BODY_MAX_JSON_VALUES=\"-7\" \
             (must be more than 0). Falling back to default 100000.",
        ]
    );
    let lines = logged_while(|| refused = limit("2MB", "1.5"))?;
    assert_eq!(refused, RequestBodyLimit::ordinary());
    assert_eq!(
        lines,
        [
            "WARN Invalid environment variable REQUEST_BODY_MAX_BYTES=\"2MB\" \
             (expected a whole number). Falling back to default 1048576.",
            "WARN Invalid environment variable REQUEST_BODY_MAX_JSON_VALUES=\"1.5\" \
             (expected a whole number). Falling back to default 100000.",
        ]
    );
    Ok(())
}

/// Node's limiters read their settings with `parseIntEnvVar`: plain decimal
/// digits after JavaScript's trim, from 1 to `Number.MAX_SAFE_INTEGER`, and the
/// default, with Node's warning, for anything else.
#[test]
fn a_limiter_setting_is_read_as_node_reads_it() -> TestResult {
    let mut config = McpOAuthRateLimitConfig::default();
    let read = |window: &'static str, per_ip: &'static str, per_key: &'static str| {
        McpOAuthRateLimitConfig::from_env(&EnvSource::from_pairs([
            ("MCP_REQUEST_RATE_LIMIT_WINDOW_SECONDS", window),
            ("MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW", per_ip),
            ("MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW", per_key),
        ]))
    };
    // JavaScript's trim takes off a byte-order mark; leading zeros are read.
    let lines = logged_while(|| config = read("\u{feff}120", " 007 ", "1500"))?;
    assert_eq!(
        (
            config.mcp_request_window_seconds,
            config.mcp_request_per_ip,
            config.mcp_request_per_key
        ),
        (120, 7, 1500)
    );
    assert!(lines.is_empty());

    let lines = logged_while(|| config = read("9007199254740993", "-4", "2.0"))?;
    assert_eq!(
        (
            config.mcp_request_window_seconds,
            config.mcp_request_per_ip,
            config.mcp_request_per_key
        ),
        (900, 3000, 1500)
    );
    assert_eq!(
        lines,
        [
            "WARN Invalid environment variable MCP_REQUEST_RATE_LIMIT_WINDOW_SECONDS=\
             \"9007199254740993\" (integer is out of safe range). Falling back to default 900.",
            "WARN Invalid environment variable MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW=\"-4\" \
             (must be at least 1). Falling back to default 3000.",
            "WARN Invalid environment variable MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW=\"2.0\" \
             (expected an integer >= 1). Falling back to default 1500.",
        ]
    );
    let lines = logged_while(|| config = read("99999999999999999999", "+5", "-"))?;
    assert_eq!(
        (
            config.mcp_request_window_seconds,
            config.mcp_request_per_ip,
            config.mcp_request_per_key
        ),
        (900, 3000, 1500)
    );
    assert_eq!(
        lines,
        [
            "WARN Invalid environment variable MCP_REQUEST_RATE_LIMIT_WINDOW_SECONDS=\
             \"99999999999999999999\" (integer is out of safe range). Falling back to default 900.",
            "WARN Invalid environment variable MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW=\"+5\" \
             (expected an integer >= 1). Falling back to default 3000.",
            "WARN Invalid environment variable MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW=\"-\" \
             (expected an integer >= 1). Falling back to default 1500.",
        ]
    );
    Ok(())
}

/// The calendar feed's limits are `parsePositiveIntegerFromEnv` settings: a whole
/// number above 0 as `Number()` reads it, and the default, with Node's warning,
/// for anything else.
#[test]
fn the_calendar_feed_limits_are_read_as_node_reads_them() -> TestResult {
    let mut config = OnCallCalendarFeedRateLimitConfig::default();
    let read = |window: &'static str, per_token: &'static str, per_ip: &'static str| {
        OnCallCalendarFeedRateLimitConfig::from_env(&EnvSource::from_pairs([
            ("ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS", window),
            (
                "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
                per_token,
            ),
            ("ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW", per_ip),
        ]))
    };
    let lines = logged_while(|| config = read("1e2", "2.0", "0x10"))?;
    assert_eq!(
        (
            config.window_seconds,
            config.per_token_limit,
            config.per_ip_limit
        ),
        (100, 2, 16)
    );
    assert!(lines.is_empty());

    let lines = logged_while(|| config = read("0", "1.5", "lots"))?;
    assert_eq!(
        (
            config.window_seconds,
            config.per_token_limit,
            config.per_ip_limit
        ),
        (60, 60, 3000)
    );
    assert_eq!(
        lines,
        [
            "WARN Invalid environment variable ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS=\
             \"0\" (must be more than 0). Falling back to default 60.",
            "WARN Invalid environment variable \
             ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW=\"1.5\" \
             (expected a whole number). Falling back to default 60.",
            "WARN Invalid environment variable ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW=\
             \"lots\" (expected a whole number). Falling back to default 3000.",
        ]
    );
    Ok(())
}

/// Node's `req.headers` holds a cluster key header sent more than once as its values
/// joined with `", "`, each byte one character (latin1), and an empty `clusterkey` as no
/// key, so `x-clusterkey` is read; `getWrongKeyDigest` HMACs what it holds under the
/// URI-encoded installation key. The values were read by a Node 26 `http` server from
/// the same raw headers, and the digests printed by its `crypto.createHmac`.
#[test]
fn a_cluster_key_header_is_read_and_digested_as_node_reads_it() -> TestResult {
    let read =
        |values: &[(&'static str, &[u8])]| -> Result<Option<String>, Box<dyn std::error::Error>> {
            let mut headers = axum::http::HeaderMap::new();
            for (name, value) in values {
                headers.append(*name, axum::http::HeaderValue::from_bytes(value)?);
            }
            Ok(ClusterKeyAuthorization::presented_cluster_key(&headers))
        };
    assert_eq!(
        read(&[("clusterkey", b"wrong-a"), ("clusterkey", b"wrong-b")])?.as_deref(),
        Some("wrong-a, wrong-b")
    );
    assert_eq!(
        read(&[("clusterkey", b"caf\xe9")])?.as_deref(),
        Some("caf\u{e9}")
    );
    assert_eq!(
        read(&[("clusterkey", b""), ("clusterkey", b"")])?.as_deref(),
        Some(", ")
    );
    assert_eq!(
        read(&[("clusterkey", b""), ("x-clusterkey", b"k")])?.as_deref(),
        Some("k")
    );
    assert_eq!(read(&[("x-other", b"k")])?, None);

    let secret = ["cluster", "key with / and ?"].join(" ");
    let auth = ClusterKeyAuthorization::new(
        Some(secret),
        "unused",
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::default(),
    );
    assert_eq!(
        auth.expected_wire_key(),
        "cluster%20key%20with%20%2F%20and%20%3F"
    );
    for (presented, digest) in [
        (
            "wrong-a, wrong-b",
            "424e5a8b066bde3d19d4649be740f35835b1ab69e9638335ed990d092ceba616",
        ),
        (
            "caf\u{e9}",
            "ab3822f6ee336a2d9451269ebf246dd35a8896cdb4be8080828f440ace8dafda",
        ),
        (
            ", ",
            "04985114fe495b6016f7ef17d851c8ce8d24b61a7f0586ad3609fdd68e572db5",
        ),
    ] {
        assert_eq!(auth.wrong_key_digest(Some(presented)), digest);
    }
    Ok(())
}

/// The user a per-user limit counts is read as Node reads it: no user is `anonymous`,
/// and an id is not trimmed. `SubscriberNotificationTestSendRateLimit.resolveUserKey`
/// keeps a UUID in lower case and anything else as `invalid`;
/// `VerificationCodeRateLimit.resolveUserKey` keeps the id as a key segment.
#[test]
fn a_limited_users_id_is_read_untrimmed_as_node_reads_it() {
    let id = "0B9F3C1E-6A2D-4C8B-9E7F-1A2B3C4D5E6F";
    assert_eq!(
        resolve_subscriber_notification_user_key(Some(id)),
        id.to_lowercase()
    );
    for other in [format!(" {id} "), String::new(), "u1".to_string()] {
        assert_eq!(
            resolve_subscriber_notification_user_key(Some(&other)),
            "invalid"
        );
    }
    assert_eq!(resolve_subscriber_notification_user_key(None), "anonymous");
    assert_eq!(
        VerificationCodeRateLimit::resolve_user_key(Some(" u1 ")),
        "_u1_"
    );
    assert_eq!(VerificationCodeRateLimit::resolve_user_key(Some("")), "");
    assert_eq!(
        VerificationCodeRateLimit::resolve_user_key(None),
        "anonymous"
    );
}

/// A store that never answers.
#[derive(Debug)]
struct SilentStore;

#[async_trait::async_trait]
impl RateLimitStore for SilentStore {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }
    async fn get_count(&self, _: &str) -> Result<u64, RateLimitStoreError> {
        std::future::pending().await
    }
    async fn increment_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        std::future::pending().await
    }
    async fn decrement_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        std::future::pending().await
    }
    async fn check_and_add_distinct(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        std::future::pending().await
    }
    async fn claim_once(&self, _: &str, _: &str, _: u64) -> Result<bool, RateLimitStoreError> {
        std::future::pending().await
    }
}

/// `WrongKeyLimit.check` gives up on a count that takes longer than
/// `WRONG_KEY_COUNT_TIMEOUT_MS` (2 s), and the key is compared without it.
#[tokio::test]
async fn a_wrong_cluster_key_count_that_takes_too_long_lets_the_key_be_compared() {
    let mut limit = WrongClusterKeyLimit::new(Arc::new(SilentStore));
    assert_eq!(limit.count_timeout, std::time::Duration::from_millis(2_000));
    limit.count_timeout = std::time::Duration::from_millis(20);
    let started = std::time::Instant::now();
    assert!(limit.check("203.0.113.7", Some("digest")).await.is_none());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));

    // The store answers nothing else either.
    let store = SilentStore;
    let moment = std::time::Duration::from_millis(1);
    assert!(tokio::time::timeout(moment, store.get_count("k"))
        .await
        .is_err());
    assert!(tokio::time::timeout(moment, store.increment_by("k", 1, 1))
        .await
        .is_err());
    assert!(tokio::time::timeout(moment, store.decrement_by("k", 1, 1))
        .await
        .is_err());
    assert!(tokio::time::timeout(moment, store.claim_once("k", "v", 1))
        .await
        .is_err());
}

/// Port of Node's `RequestBodyLimit.test.ts` + `IngestRequestPath.ts`: ordinary routes take
/// `REQUEST_BODY_MAX_BYTES` (default 1 MiB), listed large routes take 50 MiB, small routes keep
/// their tighter caps regardless of `REQUEST_BODY_MAX_BYTES`, and ingest paths are bypassed. What
/// is sent to a form takes files wherever the form is, which Node listed for two of six (#17786).
#[tokio::test]
async fn request_body_limit_route_table_and_json_413_match_node() -> TestResult {
    let ordinary = RequestBodyLimit::ordinary();
    let raised = RequestBodyLimit {
        bytes: 4 * 1024 * 1024,
        values: 250_000,
        objects_arrays_and_strings: 250_000,
    };

    for path in [
        "/api/monitor",
        "/api/monitor/get-list",
        "/api/incident/0b5b3b9e-1e8f-4c3a-9a9e-0b5b3b9e1e8f",
        "/api/identity/login",
        "/login",
        "/api/status-page/overview/0b5b3b9e-1e8f-4c3a-9a9e-0b5b3b9e1e8f",
        "/api/status-page/forms/page-1/form-1/follow-up/people",
        "/api/form/public/share-key/follow-up/people",
        "/api/form/custom-domain/follow-up",
        "/api/file-anything",
        "/api/filex",
        "/probe-ingestx/probe/response/ingest",
        "/mcp",
        "/nothing/answers/this",
        "/",
        "",
    ] {
        assert_eq!(
            request_body_limit_for_path(path, ordinary),
            ordinary,
            "{path}"
        );
        assert_eq!(request_body_limit_for_path(path, raised), raised, "{path}");
        assert!(!reads_body_after_authentication(path), "{path}");
    }

    for (path, expected, after_auth) in [
        ("/api/file", RequestBodyLimit::file(), false),
        ("/API/File/", RequestBodyLimit::file(), false),
        (
            "/probe-ingest/probe/response/ingest",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/ingestor/probe/response/ingest",
            RequestBodyLimit::large(),
            false,
        ),
        ("/probe/response/ingest", RequestBodyLimit::large(), false),
        (
            "/probe-ingest/probe/vmware/collection",
            RequestBodyLimit::report(),
            true,
        ),
        (
            "/Probe-Ingest/Probe/VMware/Collection/",
            RequestBodyLimit::report(),
            true,
        ),
        (
            "/ingestor/probe/xcp-ng/collection",
            RequestBodyLimit::report(),
            true,
        ),
        (
            "/probe/openstack/collection",
            RequestBodyLimit::report(),
            true,
        ),
        (
            "/probe/storage-array/collection",
            RequestBodyLimit::report(),
            true,
        ),
        ("/probe/host/collection", RequestBodyLimit::report(), true),
        ("/telemetry-writer/insert", RequestBodyLimit::report(), true),
        (
            "/incoming-email/sendgrid/secret",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/server-monitor/response/ingest/key",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/server-monitor-ingest/server-monitor/response/ingest/key",
            RequestBodyLimit::large(),
            false,
        ),
        ("/incoming-request/key", RequestBodyLimit::large(), false),
        (
            "/incoming-request-ingest/incoming-request/key",
            RequestBodyLimit::large(),
            false,
        ),
        ("/fluentd/v1/logs", RequestBodyLimit::large(), true),
        (
            "/telemetry/fluentd/v1/logs",
            RequestBodyLimit::large(),
            true,
        ),
        (
            "/telemetry/security-events/v1/ingest",
            RequestBodyLimit::large(),
            true,
        ),
        ("/pyroscope/ingest", RequestBodyLimit::large(), true),
        (
            "/telemetry/source-maps/v1/upload",
            RequestBodyLimit::large(),
            true,
        ),
        ("/dsyms/v1/upload", RequestBodyLimit::large(), true),
        (
            "/pyroscope/push.v1.PusherService/Push",
            RequestBodyLimit::large(),
            true,
        ),
        (
            "/telemetry/fivetran/v1/webhook/key-1",
            RequestBodyLimit::large(),
            true,
        ),
        ("/airbyte/v1/webhook/key-2", RequestBodyLimit::large(), true),
        ("/workflow/manual/run/id", RequestBodyLimit::large(), false),
        (
            "/api/huntress/webhook/key",
            RequestBodyLimit::large(),
            false,
        ),
        ("/runbook/execute", RequestBodyLimit::large(), false),
        (
            "/runner-ingest/job/id/result",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/runbook-agent-ingest/job/id/result",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/kubernetes-ai-agent-ingest/job/id/result",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/resource-ai-agent-ingest/job/id/result",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/ai-agent-data/llm-completion",
            RequestBodyLimit::large(),
            false,
        ),
        ("/api/ai-agent-task", RequestBodyLimit::large(), false),
        ("/api/ai-agent-task/id", RequestBodyLimit::large(), false),
        (
            "/api/ai-agent-task-log/id",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/notification/email/send",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/form/public/share-key/submit",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/form/public/share-key/follow-up/reply",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/form/custom-domain/submit",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/form/custom-domain/follow-up/reply",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/status-page/forms/page-1/form-1/submit",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/status-page/forms/page-1/form-1/follow-up/reply",
            RequestBodyLimit::large(),
            false,
        ),
        ("/api/tool-import/upload", RequestBodyLimit::large(), false),
        (
            "/api/security-watchlist/import",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/incident-video-call/id/transcript",
            RequestBodyLimit::large(),
            false,
        ),
        ("/api/status-page", RequestBodyLimit::large(), false),
        ("/api/status-page/id", RequestBodyLimit::large(), false),
        (
            "/api/status-page/id/update-item",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/status-page-subscriber-notification-template",
            RequestBodyLimit::large(),
            false,
        ),
        ("/api/dashboard/id", RequestBodyLimit::large(), false),
        (
            "/api/identity/scim/v2/id/Groups/group",
            RequestBodyLimit::large(),
            false,
        ),
        ("/scim/v2/id/Bulk", RequestBodyLimit::large(), false),
        (
            "/status-page-scim/v2/id/Users",
            RequestBodyLimit::large(),
            false,
        ),
        ("/api/github/webhook", RequestBodyLimit::large(), false),
        ("/api/gitlab/webhook", RequestBodyLimit::large(), false),
        (
            "/api/gitlab/webhook/repo-1",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/forgejo/webhook/repo-1",
            RequestBodyLimit::large(),
            false,
        ),
        (
            "/api/gitea/webhook/repo-1",
            RequestBodyLimit::large(),
            false,
        ),
        ("/api/billing/webhook", RequestBodyLimit::large(), false),
        (
            "/api/status-page/custom-domain-readiness/proof-1",
            RequestBodyLimit::large(),
            true,
        ),
        ("/mcp/oauth/token", RequestBodyLimit::mcp_oauth(), false),
        ("/docs/feedback", RequestBodyLimit::docs_report(), false),
        (
            "/docs/search/found-nothing",
            RequestBodyLimit::docs_report(),
            false,
        ),
        ("/opamp/v1", RequestBodyLimit::opamp(), true),
        ("/telemetry/opamp/v1", RequestBodyLimit::opamp(), true),
    ] {
        assert_eq!(
            request_body_limit_for_path(path, ordinary),
            expected,
            "{path}"
        );
        // Listed routes are unaffected by REQUEST_BODY_MAX_BYTES.
        assert_eq!(
            request_body_limit_for_path(path, raised),
            expected,
            "{path}"
        );
        assert_eq!(reads_body_after_authentication(path), after_auth, "{path}");
    }

    for ingest in [
        "/otlp/v1/traces",
        "/telemetry/otlp/v1/logs",
        "/session-replay/v1/chunk",
        "/telemetry/session-replay/v1/chunk",
        "/vercel/v1/logs",
        "/telemetry/vercel/v1/logs",
        "/aws-firehose/v1/metrics",
        "/telemetry/gcp-pubsub/v1/logs",
        "/sentry/api/1/envelope/",
        "/telemetry/sentry/api/42/store/",
        "/prometheus/api/v1/write",
        "/telemetry/loki/api/v1/push",
        "/services/collector/event",
        "/telemetry/datadog/api/v2/logs",
        "/api/v2/logs",
        "/telemetry/fluentd/v1/logs",
        "/probe-ingest/probe/vmware/collection",
        "/telemetry/opamp/v1",
    ] {
        assert!(is_ingest_request_path(ingest), "expected ingest: {ingest}");
    }
    for non_ingest in [
        "/api/file",
        "/api/monitor",
        "/runner-ingest/job/1/result",
        "/resource-ai-agent-ingest/job/1/result",
        "/api/notification/email/send",
        "/api/billing/webhook",
    ] {
        assert!(
            !is_ingest_request_path(non_ingest),
            "expected non-ingest: {non_ingest}"
        );
    }

    // JSON 413 refusal response matches Node's `StartServer` / `RequestBodyRefusal`.
    let resp_1m = request_body_too_large_response(DEFAULT_REQUEST_BODY_BYTES);
    assert_eq!(resp_1m.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        resp_1m
            .headers()
            .get(axum::http::header::CONNECTION)
            .and_then(|v| v.to_str().ok()),
        Some("close")
    );
    assert_eq!(
        json_body(resp_1m).await?,
        serde_json::json!({
            "error": "What was sent is larger than the 1\u{a0}MB OneUptime takes in one request to this address, so this did not finish. Try again with less at once."
        })
    );

    let resp_50m = request_body_too_large_response(LARGE_REQUEST_BODY_BYTES);
    assert_eq!(resp_50m.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        json_body(resp_50m).await?,
        serde_json::json!({
            "error": "What was sent is larger than the 50 MB OneUptime takes in one request, so this did not finish. Try again with less at once, such as a smaller file."
        })
    );
    Ok(())
}
