//! `PgAuthResolver`, pinned to Node.
//!
//! `fixtures/pg_auth_rows.sql` writes users, sessions, projects, teams, team members, team
//! permissions, labels, API keys, a custom role given to a team and to a key (with the copies of
//! its permissions each holder carries), the master API key and project and server SSO
//! providers as Node writes them. `fixtures/node_answers.json` is what Node's own middleware and services
//! (`UserMiddleware.readRequestSession`, `UserService.isUserBlocked`, `ProjectService`,
//! `AccessTokenService`, `TeamMemberService.getTeamIdsForUser`,
//! `UserMiddleware.isSsoSatisfiedForProject`, `ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware`,
//! `JSONWebToken.decode`, `McpDelegationToken`) answered for those rows, run with ts-jest against
//! a database seeded from that file, with Valkey, the clock at 2026-12-01T00:00:00Z, billing on
//! and the plans below. Each test here asks `PgAuthResolver` the same of the same rows. Last,
//! the run made the writes that change someone's permissions (`TeamMemberService.refreshTokens`
//! after memberships ended, `AccessTokenService.invalidateUserTenantAccessPermissions` after a
//! team's permissions changed), and kept what Valkey held and what was published after each;
//! then the writes that change access otherwise (`accessWrites`: a sign-out, an account blocked,
//! made a master admin and deleted, a project blocked, sign-in rules, the master API key,
//! session lengths, many sessions ended at once), and kept what each published.
//!
//! The tokens Node signed are kept in parts (header, payload, MAC) and joined here; the tokens
//! the fixture only describes are built here as Node's run built them, and checked against the
//! digest of what Node read. The tokens Rust signs (`session_token::sign_session_token`, and
//! `ou-auth`'s `JsonWebToken`) were read by Node: their digests and Node's verdicts are kept,
//! and signed again here.

use async_trait::async_trait;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{TimeZone, Utc};
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderName, HeaderValue};
use ou_auth::crypto_tokens::{JsonWebToken, SsoSignInClaims, TokenSigningKey, UserSessionClaims};
use ou_auth::session_length::{SessionLengthRule, SessionLengthSource, SessionLengths};
use ou_auth::AuthError;
use ou_base_api::session_token::{
    decode_session_token, decode_sso_sign_in, sign_ordered, sign_session_token, verify_claims,
    SessionTokenFields, TokenRefusal,
};
use ou_base_api::signing_key::is_well_formed_installation_key;
use ou_base_api::{
    authenticate_request, AccessChange, AccessChangeAnnouncer, AuthClock, AuthRequestInput,
    AuthResolver, PgAuthResolver, PgAuthSettings, ProjectAuthState, ResolvedApiKey, SsoCheckStatus,
    SubscriptionPlan, ACCESS_CHANGES_CHANNEL, PERMISSION_MARK_KEYS_START,
};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_db_pg::{
    DbError, InteractionProps, PermissionRefreshRelay, PermissionRefresher, UserPermission,
    UserType,
};
use ou_testkit::{until_a_statement_waits, TestPgDatabase};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256, Sha384, Sha512};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::error::Error;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

pub(super) type TestResult = Result<(), Box<dyn Error>>;

/// `ENCRYPTION_SECRET` and `ENCRYPTION_SECRET_PREVIOUS` of Node's run.
pub(super) const SECRET: &str = concat!("pg-auth-", "fixture-", "signing-", "value");
const PREVIOUS_SECRET: &str = concat!("pg-auth-", "fixture-", "earlier-", "value");
/// The key the fixture's "another key" tokens are signed with.
const OTHER_KEY: &str = concat!("another-", "signing-", "value");
/// 2026-12-01T00:00:00Z, Node's clock.
pub(super) const NOW_MS: i64 = 1_796_083_200_000;

/// The `SUBSCRIPTION_PLAN_*` of Node's run.
const PLANS: [(&str, &str); 4] = [
    (
        "SUBSCRIPTION_PLAN_FREE",
        "Free,plan_free_monthly,plan_free_yearly,0,0,1,0",
    ),
    (
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,plan_growth_monthly,plan_growth_yearly,22,220,2,0",
    ),
    (
        "SUBSCRIPTION_PLAN_SCALE",
        "Scale,plan_scale_monthly,plan_scale_yearly,99,990,3,0",
    ),
    (
        "SUBSCRIPTION_PLAN_ENTERPRISE",
        "Enterprise,plan_enterprise_monthly,plan_enterprise_yearly,0,0,4,0",
    ),
];

#[derive(Debug)]
pub(super) struct FixedClock(AtomicI64);

impl FixedClock {
    pub(super) fn at(ms: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(ms)))
    }

    pub(super) fn set(&self, ms: i64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl AuthClock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Node's answers. What it keeps of a member's permissions names its version of the rows they come
/// from: this release's stands in its place, as a migration has changed rows since.
fn answers() -> Result<Value, serde_json::Error> {
    let answers = include_str!("../fixtures/node_answers.json");
    serde_json::from_str(&answers.replace("1809186970000", "1809359210000"))
}

fn list<'a>(answers: &'a Value, name: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    Ok(answers[name]
        .as_array()
        .ok_or_else(|| format!("{name} is not a list"))?)
}

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(value[name]
        .as_str()
        .ok_or_else(|| format!("{name} is not text in {value}"))?)
}

pub(super) fn settings() -> PgAuthSettings {
    PgAuthSettings {
        encryption_secret: Some(SECRET.to_string()),
        previous_encryption_secret: Some(PREVIOUS_SECRET.to_string()),
        billing_enabled: true,
        subscription_plans: SubscriptionPlan::from_env(
            PLANS.map(|(name, value)| (name.to_string(), value.to_string())),
        ),
        mcp_oauth_enabled: true,
        enterprise_edition: true,
    }
}

/// A fresh database with Node's schema and the fixture's rows.
pub(super) async fn seeded() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn Error>> {
    ou_testkit::trace_everything();
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let rows = include_str!("../fixtures/pg_auth_rows.sql")
        .replace("{{ENCRYPTION_SECRET}}", SECRET)
        .replace("{{PREVIOUS_ENCRYPTION_SECRET}}", PREVIOUS_SECRET);
    sqlx::raw_sql(sqlx::AssertSqlSafe(rows.as_str()))
        .execute(&pool)
        .await?;
    Ok(Some((db, pool)))
}

fn resolver_on(pool: &PgPool, clock: Arc<FixedClock>) -> PgAuthResolver {
    PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(clock)
        .with_shared_cache(Arc::new(LocalCacheBackend::new(10_000)))
}

/// A JWT Node signed, from its parts.
fn joined(parts: &Value) -> Result<String, Box<dyn Error>> {
    let mac = hex::decode(text(parts, "mac")?)?;
    Ok(format!(
        "{}.{}.{}",
        URL_SAFE_NO_PAD.encode(text(parts, "header")?),
        URL_SAFE_NO_PAD.encode(text(parts, "payload")?),
        URL_SAFE_NO_PAD.encode(mac)
    ))
}

fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn encode_as(data: &[u8], encoding: &str) -> String {
    match encoding {
        "padded" => URL_SAFE.encode(data),
        "standard" => STANDARD_NO_PAD.encode(data),
        _ => URL_SAFE_NO_PAD.encode(data),
    }
}

/// `crypto.createHmac`, for the algorithms a token may name.
fn mac_of(alg: &str, key: &str, message: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let key = key.as_bytes();
    let message = message.as_bytes();
    Ok(match alg {
        "HS256" => {
            let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|e| e.to_string())?;
            mac.update(message);
            mac.finalize().into_bytes().to_vec()
        }
        "HS384" => {
            let mut mac = Hmac::<Sha384>::new_from_slice(key).map_err(|e| e.to_string())?;
            mac.update(message);
            mac.finalize().into_bytes().to_vec()
        }
        "HS512" => {
            let mut mac = Hmac::<Sha512>::new_from_slice(key).map_err(|e| e.to_string())?;
            mac.update(message);
            mac.finalize().into_bytes().to_vec()
        }
        _ => Vec::new(),
    })
}

/// A token the fixture describes, built as Node's run built it.
fn crafted(case: &Value) -> Result<String, Box<dyn Error>> {
    let encoding = case["encoding"].as_str().unwrap_or("url");
    let head = format!(
        "{}.{}{}",
        encode_as(text(case, "header")?.as_bytes(), encoding),
        encode_as(text(case, "payload")?.as_bytes(), encoding),
        case["tail"].as_str().unwrap_or_default()
    );
    let key = match case["key"].as_str() {
        Some("other") => OTHER_KEY,
        _ => SECRET,
    };
    let mac = mac_of(case["alg"].as_str().unwrap_or("HS256"), key, &head)?;
    Ok(match case["signature"].as_str().unwrap_or("good") {
        "empty" => format!("{head}."),
        "absent" => head,
        "extra" => format!(
            "{head}.{}.{}",
            encode_as(&mac, encoding),
            encode_as(&mac, encoding)
        ),
        "altered" => {
            let mut altered = mac;
            if let Some(first) = altered.first_mut() {
                *first ^= 1;
            }
            format!("{head}.{}", encode_as(&altered, encoding))
        }
        _ => format!("{head}.{}", encode_as(&mac, encoding)),
    })
}

/// Every number as a JavaScript number, so `1` and `1.0` are one.
fn as_js_numbers(value: Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, Value::from),
        Value::Array(items) => Value::Array(items.into_iter().map(as_js_numbers).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(name, value)| (name, as_js_numbers(value)))
                .collect(),
        ),
        other => other,
    }
}

/// What `JSONWebToken.decode` gave, as far as the Rust reading carries it.
fn node_decoded(node: &Value, purpose: &str) -> Value {
    as_js_numbers(node_decoded_as_given(node, purpose))
}

fn node_decoded_as_given(node: &Value, purpose: &str) -> Value {
    let Some(accepted) = node.get("accepted") else {
        return json!("refused");
    };
    if purpose == "user-session" {
        json!({
            "userId": accepted["userId"],
            "email": accepted["email"],
            "isMasterAdmin": accepted["isMasterAdmin"],
            "isGlobalLogin": accepted["isGlobalLogin"],
            "sessionId": accepted["sessionId"],
            "signedInAtMs": accepted["signedInAtMs"],
            "lastActiveAtMs": accepted["lastActiveAtMs"],
            "exp": accepted["expiresAtMs"].as_f64().map(|ms| (ms / 1000.0).floor() as i64),
        })
    } else {
        json!({
            "userId": accepted["userId"],
            "projectId": accepted["projectId"],
            "ssoProviderId": accepted["ssoProviderId"],
            "ssoProviderType": accepted["ssoProviderType"],
            "issuedAtMs": accepted["issuedAtMs"],
        })
    }
}

fn rust_decoded(token: &str, purpose: &str, now_ms: i64) -> Value {
    as_js_numbers(rust_decoded_as_given(token, purpose, now_ms))
}

fn rust_decoded_as_given(token: &str, purpose: &str, now_ms: i64) -> Value {
    if purpose == "user-session" {
        decode_session_token(token, SECRET, now_ms).map_or(json!("refused"), |read| {
            json!({
                "userId": read.user_id,
                "email": read.email,
                "isMasterAdmin": read.is_master_admin,
                "isGlobalLogin": read.is_global_login,
                "sessionId": read.session_id,
                "signedInAtMs": read.signed_in_at_ms,
                "lastActiveAtMs": read.last_active_at_ms,
                "exp": read.exp,
            })
        })
    } else {
        decode_sso_sign_in(token, SECRET, now_ms).map_or(json!("refused"), |read| {
            json!({
                "userId": read.user_id,
                "projectId": read.project_id,
                "ssoProviderId": read.sso_provider_id,
                "ssoProviderType": read.sso_provider_type,
                "issuedAtMs": read.issued_at_ms,
            })
        })
    }
}

/// `readRequestSession`'s verdict, from the resolver: the claims and, as the request pipeline
/// asks next, whether the account is blocked.
async fn rust_session(resolver: &PgAuthResolver, token: &str) -> Result<Value, Box<dyn Error>> {
    Ok(match resolver.resolve_user_session(token).await {
        Ok(claims) => {
            let kind = if resolver.is_user_blocked(&claims.user_id).await? {
                "blocked"
            } else {
                "user"
            };
            json!({
                "kind": kind,
                "userId": claims.user_id,
                "sessionId": claims.session_id,
                "isMasterAdmin": claims.is_master_admin,
            })
        }
        Err(DbError::NotAuthenticated(_)) => json!({ "kind": "invalid" }),
        Err(other) => return Err(other.into()),
    })
}

fn node_session(node: &Value) -> Value {
    if node.get("userId").is_none() {
        return json!({ "kind": node["kind"] });
    }
    json!({
        "kind": node["kind"],
        "userId": node["userId"],
        "sessionId": node["sessionId"],
        "isMasterAdmin": node["isMasterAdmin"],
    })
}

#[tokio::test]
async fn tokens_node_signs_are_read_as_node_reads_them() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    for case in list(&answers, "sessions")? {
        let name = text(case, "name")?;
        let token = joined(&case["token"])?;
        assert_eq!(
            rust_decoded(&token, "user-session", NOW_MS),
            node_decoded(&case["decoded"], "user-session"),
            "{name}: the token"
        );
        assert_eq!(
            rust_session(&resolver, &token).await?,
            node_session(&case["session"]),
            "{name}: the session"
        );
    }
    Ok(())
}

#[tokio::test]
async fn every_token_the_fixture_describes_gets_nodes_verdict() -> TestResult {
    let answers = answers()?;
    let cases = list(&answers, "crafted")?;
    assert!(cases.len() > 70);
    for case in cases {
        let name = text(case, "name")?;
        let purpose = text(case, "purpose")?;
        let token = crafted(case)?;
        assert_eq!(digest(&token), text(case, "digest")?, "{name}: the token");
        assert_eq!(
            rust_decoded(&token, purpose, NOW_MS),
            node_decoded(&case["node"], purpose),
            "{name}"
        );
    }
    Ok(())
}

/// #13990: `jsonwebtoken` refuses a token whose `nbf` or `exp` is there but is not a number
/// ("invalid nbf value", "invalid exp value"), whatever else it is, and compares one that is as
/// a number, fractions and all. Node's run pins text for each (`crafted`); this pins every other
/// kind of JSON value.
#[test]
fn a_time_claim_that_is_not_a_number_is_refused_as_jsonwebtoken_refuses_it() -> TestResult {
    let now_secs = NOW_MS / 1000;
    let verdict = |claim: &str, value: &Value| {
        let token = sign_ordered(SECRET, &[("userId", json!("a")), (claim, value.clone())]);
        verify_claims(&token, SECRET, NOW_MS).err()
    };
    let not_numbers = [
        Value::Null,
        json!(true),
        json!(false),
        json!(""),
        json!(now_secs.to_string()),
        json!([]),
        json!([now_secs]),
        json!({}),
        json!({ "seconds": now_secs }),
    ];
    for claim in ["nbf", "exp"] {
        for value in &not_numbers {
            assert_eq!(
                verdict(claim, value),
                Some(TokenRefusal::TimeClaim),
                "{claim}: {value}"
            );
        }
    }
    // A number is a time to `jsonwebtoken`, against the whole seconds of now.
    let now = now_secs as f64;
    let numbers = [
        ("nbf", json!(now + 0.5), Some(TokenRefusal::NotActive)),
        ("nbf", json!(now), None),
        ("nbf", json!(now - 0.5), None),
        ("nbf", json!(-1), None),
        ("exp", json!(now + 0.5), None),
        ("exp", json!(now), Some(TokenRefusal::Expired)),
        ("exp", json!(now - 0.5), Some(TokenRefusal::Expired)),
        ("exp", json!(1e21), None),
    ];
    for (claim, value, refused) in numbers {
        assert_eq!(verdict(claim, &value), refused, "{claim}: {value}");
    }
    Ok(())
}

/// The tokens Rust signs, signed with the inputs of the ones the fixture's Node run read.
fn rust_signed() -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let signed_at = NOW_MS / 1000 - 60;
    let alice = SessionTokenFields {
        user_id: "a0000000-0000-4000-8000-000000000001".into(),
        email: "alice@example.com".into(),
        name: "Alice".into(),
        timezone: Some("Europe/London".into()),
        is_master_admin: false,
        is_global_login: true,
        session_id: "60000000-0000-4000-8000-000000000001".into(),
        signed_in_at_ms: Some(NOW_MS - 3_600_000),
        last_active_at_ms: Some(NOW_MS - 600_000),
    };
    let admin = SessionTokenFields {
        user_id: "a0000000-0000-4000-8000-000000000003".into(),
        email: "admin@example.com".into(),
        name: "Admin".into(),
        timezone: None,
        is_master_admin: true,
        is_global_login: true,
        session_id: "60000000-0000-4000-8000-000000000004".into(),
        signed_in_at_ms: None,
        last_active_at_ms: None,
    };
    let key = TokenSigningKey::from_encryption_secret(Some(SECRET));
    let when = Utc
        .timestamp_opt(signed_at, 0)
        .single()
        .ok_or("no such time")?;
    let sso = |project_id: Option<&str>, provider_id: &str, provider_type: &str| SsoSignInClaims {
        user_id: alice.user_id.clone(),
        project_id: project_id.map(str::to_string),
        name: "Alice".into(),
        email: alice.email.clone(),
        is_master_admin: false,
        is_general_login: false,
        sso_provider_id: Some(provider_id.to_string()),
        sso_provider_type: Some(provider_type.to_string()),
    };
    Ok(vec![
        (
            "base-api session, Alice".into(),
            sign_session_token(SECRET, &alice, signed_at, 900),
        ),
        (
            "base-api session, Admin".into(),
            sign_session_token(SECRET, &admin, signed_at, 900),
        ),
        (
            "ou-auth session, Alice".into(),
            JsonWebToken::sign_user_login_token(
                &key,
                &UserSessionClaims {
                    user_id: alice.user_id.clone(),
                    email: alice.email.clone(),
                    name: alice.name.clone(),
                    timezone: alice.timezone.clone(),
                    is_master_admin: false,
                    is_global_login: true,
                    session_id: alice.session_id.clone(),
                    signed_in_at: alice.signed_in_at_ms,
                    last_active_at: alice.last_active_at_ms,
                },
                900,
                Some(when),
            )?,
        ),
        (
            "ou-auth project SSO sign-in, Alice on SSO".into(),
            JsonWebToken::sign_sso_token(
                &key,
                &sso(
                    Some("b0000000-0000-4000-8000-000000000003"),
                    "70000000-0000-4000-8000-000000000001",
                    "ProjectSSO",
                ),
                None,
                Some(when),
            )?,
        ),
        (
            "ou-auth global SSO sign-in, Alice".into(),
            JsonWebToken::sign_sso_token(
                &key,
                &sso(None, "71000000-0000-4000-8000-000000000001", "GlobalSSO"),
                None,
                Some(when),
            )?,
        ),
    ])
}

#[tokio::test]
async fn tokens_rust_signs_are_the_ones_node_accepted() -> TestResult {
    let answers = answers()?;
    let node = list(&answers, "rustSigned")?;
    let signed = rust_signed()?;
    assert_eq!(signed.len(), node.len());
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    for ((name, token), node) in signed.iter().zip(node) {
        assert_eq!(text(node, "name")?, name);
        assert_eq!(
            digest(token),
            text(node, "digest")?,
            "{name}: Node read this token"
        );
        let purpose = text(node, "purpose")?;
        // Node took it, and reads it as Rust does.
        assert!(node["decoded"].get("accepted").is_some(), "{name}");
        assert_eq!(
            rust_decoded(token, purpose, NOW_MS),
            node_decoded(&node["decoded"], purpose),
            "{name}"
        );
        if purpose == "user-session" {
            assert_eq!(node["session"]["kind"], json!("user"), "{name}");
            assert_eq!(
                rust_session(&resolver, token).await?,
                node_session(&node["session"]),
                "{name}"
            );
        } else {
            assert_eq!(node["ssoOnSso"], json!({ "ok": true }), "{name}");
            let cookie = if name.contains("global") {
                format!("global-sso-token={token}")
            } else {
                format!("sso-b0000000-0000-4000-8000-000000000003={token}")
            };
            let mut headers = HeaderMap::new();
            headers.insert(http::header::COOKIE, HeaderValue::from_str(&cookie)?);
            assert_eq!(
                resolver
                    .check_project_sso(
                        "a0000000-0000-4000-8000-000000000001",
                        "b0000000-0000-4000-8000-000000000003",
                        &headers
                    )
                    .await?,
                SsoCheckStatus::Satisfied,
                "{name}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn accounts_and_projects_stand_as_node_says() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    for case in list(&answers, "isUserBlocked")? {
        let user_id = text(case, "userId")?;
        assert_eq!(
            json!({ "ok": resolver.is_user_blocked(user_id).await? }),
            case["node"],
            "{user_id}"
        );
    }
    let server_requires_sso = answers["globalRequireSsoForLogin"]["ok"]
        .as_bool()
        .ok_or("the server's rule")?;
    for case in list(&answers, "projects")? {
        let project_id = text(case, "projectId")?;
        // The plan a request in the project is held to (`ProjectService.getCurrentPlan`), or
        // Node's refusal when it cannot be told.
        let plan = &case["currentPlan"];
        let read = resolver.get_current_plan(project_id).await;
        match plan.get("error") {
            Some(error) => {
                assert_eq!(error["kind"], json!("BadDataException"), "{project_id}");
                let refused = read.err().ok_or("let in")?;
                assert!(matches!(refused, DbError::BadData(_)), "{refused:?}");
                assert_eq!(
                    json!({ "code": refused.http_status(), "message": refused.to_string() }),
                    json!({ "code": error["code"], "message": error["message"] }),
                    "{project_id}"
                );
            }
            None => {
                let read = read?.ok_or("no plan read")?;
                assert_eq!(
                    json!({ "plan": read.plan.as_str(), "isSubscriptionUnpaid": read.is_subscription_unpaid }),
                    plan["ok"],
                    "{project_id}"
                );
            }
        }
        let project = resolver.get_project(project_id).await?;
        let Some(project) = project else {
            // Node: the project is gone (`getRequireSsoForLogin` throws, and the middleware
            // answers "Invalid tenantId").
            assert!(
                case["requireSsoForLogin"].get("error").is_some(),
                "{project_id}"
            );
            continue;
        };
        assert_eq!(project.project_id, project_id);
        assert_eq!(
            json!({ "ok": project.is_blocked }),
            case["isProjectBlocked"],
            "{project_id}"
        );
        let requires = case["requireSsoForLogin"]["ok"]
            .as_bool()
            .ok_or("the project's rule")?;
        assert_eq!(project.requires_sso, requires || server_requires_sso);
        // A plan that cannot be told is none: no one held to it gets past the check above.
        let expected = match plan.get("ok") {
            Some(ok) => (ok["plan"].clone(), ok["isSubscriptionUnpaid"].clone()),
            None => (Value::Null, json!(false)),
        };
        assert_eq!(
            (
                json!(project.current_plan.map(|plan| plan.as_str())),
                json!(project.is_subscription_unpaid)
            ),
            expected,
            "{project_id}"
        );
    }
    Ok(())
}

fn permission_json(permission: &UserPermission) -> Value {
    let mut labels = permission.label_ids.clone();
    labels.sort();
    json!({
        "permission": permission.permission,
        "labelIds": labels,
        "isBlockPermission": permission.is_block_permission,
        "scope": permission.scope.map(|scope| format!("{scope:?}")),
        "teamId": permission.team_id,
        "teamName": permission.team_name,
    })
}

/// Node's tenant permission, its labels as a set: Node lists a row's labels in the order the
/// database joins them, which nothing promises; this resolver lists them in id order.
fn node_tenant(node: &Value) -> Value {
    let Some(tenant) = node.as_object() else {
        return Value::Null;
    };
    let permissions: Vec<Value> = tenant
        .get("permissions")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    let mut row = row.clone();
                    if let Some(labels) = row.get_mut("labelIds").and_then(Value::as_array_mut) {
                        labels.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                    }
                    row
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "permissions": permissions })
}

#[tokio::test]
async fn permissions_and_teams_are_nodes() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    // With Valkey, as Node keeps the sets; and without, as a server without one reads them, or
    // one whose Valkey is away.
    let with_valkey = resolver_on(&pool, FixedClock::at(NOW_MS));
    let without_valkey =
        PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS));
    let valkey_away =
        PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS))
            .with_shared_cache(Arc::new(Away));
    for resolver in [&with_valkey, &without_valkey, &valkey_away] {
        permissions_and_teams_of(&answers, resolver).await?;
    }
    Ok(())
}

async fn permissions_and_teams_of(answers: &Value, resolver: &PgAuthResolver) -> TestResult {
    for case in list(answers, "globalPermissions")? {
        let user_id = text(case, "userId")?;
        let global = resolver.get_user_global_permissions(user_id).await?;
        assert_eq!(
            json!({ "ok": {
                "projectIds": global.project_ids,
                "globalPermissions": global.global_permissions,
            }}),
            case["node"],
            "{user_id}"
        );
    }
    for case in list(answers, "tenantPermissions")? {
        let user_id = text(case, "userId")?;
        let project_id = text(case, "projectId")?;
        let tenant = resolver
            .get_user_tenant_permissions(user_id, project_id)
            .await?;
        assert_eq!(
            tenant.map_or(Value::Null, |tenant| {
                assert!(!tenant.is_sso_sign_in_awaited);
                json!({ "permissions": tenant.permissions.iter().map(permission_json).collect::<Vec<_>>() })
            }),
            node_tenant(&case["tenant"]["ok"]),
            "{user_id} in {project_id}"
        );
        assert_eq!(
            json!({ "ok": resolver.get_user_team_ids(user_id, project_id).await? }),
            case["teamIds"],
            "{user_id} in {project_id}: teams"
        );
    }
    Ok(())
}

/// The headers of an SSO case, its tokens put back.
fn sso_headers(case: &Value, tokens: &Map<String, Value>) -> Result<HeaderMap, Box<dyn Error>> {
    let mut headers = HeaderMap::new();
    for (name, value) in case["headers"].as_object().ok_or("the case's headers")? {
        let mut value = value.as_str().ok_or("a header")?.to_string();
        for (token_name, parts) in tokens {
            value = value.replace(&format!("{{{{{token_name}}}}}"), &joined(parts)?);
        }
        headers.insert(
            HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(&value)?,
        );
    }
    Ok(headers)
}

#[tokio::test]
async fn sso_sign_ins_count_where_node_counts_them() -> TestResult {
    let answers = answers()?;
    let tokens = answers["ssoTokens"].as_object().ok_or("the SSO tokens")?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    for case in list(&answers, "sso")? {
        let name = text(case, "name")?;
        let headers = sso_headers(case, tokens)?;
        let status = resolver
            .check_project_sso(text(case, "userId")?, text(case, "projectId")?, &headers)
            .await;
        let node = match case["node"].get("error") {
            Some(error) => {
                json!({ "error": { "code": error["code"], "message": error["message"] } })
            }
            None => case["node"].clone(),
        };
        assert_eq!(
            match status {
                Ok(status) => json!({ "ok": status == SsoCheckStatus::Satisfied }),
                Err(error) => {
                    json!({ "error": { "code": error.http_status(), "message": error.to_string() } })
                }
            },
            node,
            "{name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mcp_delegation_tokens_node_signs_are_read_as_node_reads_them() -> TestResult {
    let answers = answers()?;
    // Reading a delegation token asks the database nothing.
    let pool = PgPool::connect_lazy("postgres://nobody@localhost:1/none")?;
    let clock = FixedClock::at(NOW_MS);
    let resolver = resolver_on(&pool, clock.clone());
    for case in list(&answers, "mcpDelegation")? {
        let parts = &case["token"];
        let token = format!(
            "v1.{}.{}",
            URL_SAFE_NO_PAD.encode(text(parts, "payload")?),
            URL_SAFE_NO_PAD.encode(hex::decode(text(parts, "mac")?)?)
        );
        let at = case["at"].as_i64().ok_or("at")?;
        clock.set(at);
        let read = match resolver.verify_mcp_delegation(&token).await {
            Ok(claims) => json!({
                "userId": claims.user_id,
                "projectId": claims.project_id,
                "grantId": claims.grant_id,
                "clientId": claims.client_id,
                "clientName": claims.client_name,
                "canWrite": claims.can_write,
            }),
            Err(DbError::NotAuthenticated(_)) => Value::Null,
            Err(other) => return Err(other.into()),
        };
        assert_eq!(read, case["node"], "at {at}");
    }
    Ok(())
}

/// What Node's API key middleware left on the request, or the error it answered.
fn rust_api_key_answer(answer: Result<InteractionProps, DbError>) -> Value {
    match answer {
        Err(error) => {
            json!({ "error": { "code": error.http_status(), "message": error.to_string() } })
        }
        Ok(props) => {
            let tenant = props.tenant_id.clone();
            json!({ "ok": {
                "userType": match props.user_type {
                    UserType::Api => "API",
                    UserType::MasterAdmin => "MasterAdmin",
                    _ => "other",
                },
                "tenantId": tenant,
                "apiKeyId": props.api_key_id,
                "apiKeyName": props.api_key_name,
                "userId": props.user_id,
                "isMasterAdmin": props.is_master_admin,
                "globalPermissions": props.user_global_access_permission.map(|global| json!({
                    "projectIds": global.project_ids,
                    "globalPermissions": global.global_permissions,
                })),
                "tenantPermission": tenant
                    .and_then(|tenant| props.user_tenant_access_permission.get(&tenant).cloned())
                    .map(|tenant| json!({
                        "permissions": tenant.permissions.iter().map(permission_json).collect::<Vec<_>>()
                    })),
            }})
        }
    }
}

fn node_api_key_answer(node: &Value) -> Value {
    if let Some(error) = node.get("error") {
        return json!({ "error": { "code": error["code"], "message": error["message"] } });
    }
    let mut ok = node["ok"].clone();
    ok["tenantPermission"] = node_tenant(&node["ok"]["tenantPermission"]);
    json!({ "ok": ok })
}

/// What the pipeline answers a request presenting `key`.
async fn answer_to_key(resolver: &PgAuthResolver, key: &str) -> Result<Value, Box<dyn Error>> {
    let mut input = AuthRequestInput::default();
    input.headers.insert("apikey", HeaderValue::from_str(key)?);
    Ok(rust_api_key_answer(
        authenticate_request(resolver, &input).await,
    ))
}

/// The fixture's key case `name`.
fn key_case<'a>(answers: &'a Value, name: &str) -> Result<&'a Value, Box<dyn Error>> {
    Ok(list(answers, "apiKeys")?
        .iter()
        .find(|case| case["name"] == name)
        .ok_or_else(|| format!("no key case {name}"))?)
}

#[tokio::test]
async fn api_keys_answer_as_nodes_middleware() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    for case in list(&answers, "apiKeys")? {
        let name = text(case, "name")?;
        assert_eq!(
            answer_to_key(&resolver, text(case, "key")?).await?,
            node_api_key_answer(&case["node"]),
            "{name}"
        );
    }
    // What Node left in the database: the keys used, nothing left to hash again, and every key
    // under the current secret but the one stored as written.
    let after = &answers["apiKeysAfter"];
    let used: Vec<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "ApiKey" WHERE "lastUsedAt" IS NOT NULL ORDER BY "_id""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(json!(used), after["usedKeyIds"]);
    let pending: Vec<String> = sqlx::query_scalar(
        r#"SELECT "credentialId"::text FROM "EncryptionSecretPendingRehash" ORDER BY "credentialId""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(json!(pending), after["pendingRehash"]);
    let stored: Vec<(String, bool, bool)> = sqlx::query_as(
        r#"SELECT "_id"::text,
             "apiKey" = encode(sha256(convert_to($1 || '5e000000-0000-4000-8000-' || right("_id"::text, 12), 'UTF8')), 'hex'),
             "apiKey" = '5e000000-0000-4000-8000-' || right("_id"::text, 12)
           FROM "ApiKey" ORDER BY "_id""#,
    )
    .bind(SECRET)
    .fetch_all(&pool)
    .await?;
    let stored: Vec<Value> = stored
        .into_iter()
        .map(|(id, current, written)| json!({ "id": id, "current": current, "written": written }))
        .collect();
    assert_eq!(json!(stored), after["storedAs"]);
    Ok(())
}

pub(super) fn session_for(user: &str, session: &str, is_master_admin: bool) -> String {
    sign_session_token(
        SECRET,
        &SessionTokenFields {
            user_id: user.into(),
            email: "someone@example.com".into(),
            name: "Someone".into(),
            timezone: None,
            is_master_admin,
            is_global_login: true,
            session_id: session.into(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        NOW_MS / 1000 - 60,
        900,
    )
}

#[tokio::test]
async fn when_the_server_asks_every_project_for_sso_a_master_admin_is_spared() -> TestResult {
    let answers = answers()?;
    let node = &answers["globalSsoRequired"];
    assert_eq!(node["requireSsoForLogin"], json!({ "ok": true }));
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#)
        .execute(&pool)
        .await?;
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    let sessions = [
        (
            "a0000000-0000-4000-8000-000000000003",
            "60000000-0000-4000-8000-000000000004",
            true,
        ),
        (
            "a0000000-0000-4000-8000-000000000001",
            "60000000-0000-4000-8000-000000000001",
            false,
        ),
    ];
    for ((user, session, is_master_admin), case) in sessions.iter().zip(list(node, "tenants")?) {
        assert_eq!(text(case, "userId")?, *user);
        let mut input = AuthRequestInput::default();
        input.headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!(
                "Bearer {}",
                session_for(user, session, *is_master_admin)
            ))?,
        );
        input
            .headers
            .insert("tenantid", HeaderValue::from_str(text(case, "projectId")?)?);
        let rust = match authenticate_request(&resolver, &input).await {
            Ok(props) => {
                let tenant = props
                    .user_tenant_access_permission
                    .get(text(case, "projectId")?)
                    .ok_or("no permission for the project")?;
                json!({ "ok": { "permissions": tenant.permissions.iter().map(permission_json).collect::<Vec<_>>() } })
            }
            Err(error) => {
                json!({ "error": { "code": error.http_status(), "message": error.to_string() } })
            }
        };
        let expected = match case["node"].get("error") {
            Some(error) => {
                json!({ "error": { "code": error["code"], "message": error["message"] } })
            }
            None => json!({ "ok": node_tenant(&case["node"]["ok"]) }),
        };
        assert_eq!(rust, expected, "{user}");
    }
    Ok(())
}

/// The permission sets Node keeps in Valkey: what this resolver writes for the same rows is
/// what Node wrote (its labels aside, as above) and the marks it counts under, and what Node
/// wrote is what it reads under them.
#[tokio::test]
async fn permission_sets_in_valkey_are_written_and_read_as_node_does() -> TestResult {
    let answers = answers()?;
    let written = answers["valkeyAfterPermissions"]
        .as_object()
        .ok_or("what Node wrote")?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(cache.clone());
    for (key, node) in written {
        let node_json: Value = serde_json::from_str(text(node, "value")?)?;
        let ttl = node["ttlSeconds"].as_i64().ok_or("ttl")?;
        assert!((64_800 - 60..=81_000).contains(&ttl), "{key}: {ttl}");
        if let Some(rest) = key.strip_prefix("project-permissions-") {
            let (user, project) = rest.split_once(':').ok_or("the key")?;
            resolver.get_user_tenant_permissions(user, project).await?;
        } else if let Some(user) = key.strip_prefix("user-") {
            resolver.get_user_global_permissions(user).await?;
        }
        let ours = cache.get(key).await?.ok_or("nothing written")?;
        assert_eq!(kept_json(Some(&ours))?, sorted_labels(node_json), "{key}");
    }
    // Node's own JSON, read back: put it where the rows would give another answer.
    let alice = "a0000000-0000-4000-8000-000000000001";
    let acme = "b0000000-0000-4000-8000-000000000001";
    let node_tenant_json = text(
        &written[&format!("project-permissions-{alice}:{acme}")],
        "value",
    )?;
    let node_global_json = text(&written[&format!("user-{alice}")], "value")?;
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let alice_in_acme = format!("project-permissions-{alice}:{acme}");
    let hour = Duration::from_secs(3_600);
    cache
        .set(&alice_in_acme, node_tenant_json.to_string(), hour)
        .await?;
    run(&pool, r#"DELETE FROM "TeamPermission""#).await?;
    let server = || {
        PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS))
            .with_shared_cache(cache.clone())
    };
    // One that names no marks, as a server of an older release writes it, does not count: the
    // rows do.
    let read = server().get_user_tenant_permissions(alice, acme).await?;
    assert_eq!(
        permission_names(read),
        ["CurrentUser", "ProjectUser", "UnAuthorizedSsoUser"]
    );
    keep_set(cache.as_ref(), &alice_in_acme, node_tenant_json).await?;
    keep_set(cache.as_ref(), &format!("user-{alice}"), node_global_json).await?;
    let resolver = server();
    let tenant = resolver
        .get_user_tenant_permissions(alice, acme)
        .await?
        .ok_or("Node's permission set")?;
    let expected = answers["tenantPermissions"]
        .as_array()
        .and_then(|cases| {
            cases
                .iter()
                .find(|case| case["userId"] == json!(alice) && case["projectId"] == json!(acme))
        })
        .ok_or("Alice in Acme")?;
    assert_eq!(
        json!({ "permissions": tenant.permissions.iter().map(permission_json).collect::<Vec<_>>() }),
        node_tenant(&expected["tenant"]["ok"])
    );
    let global = resolver.get_user_global_permissions(alice).await?;
    assert_eq!(global.project_ids.len(), 4);
    Ok(())
}

/// Keeps `set` under `key` as the server that built it keeps it: naming the mark of its person,
/// and of its project when it is a set in one.
async fn keep_set(cache: &dyn CacheBackend, key: &str, set: &str) -> TestResult {
    let mut marks = Vec::new();
    if let Some(user) = key.strip_prefix("user-") {
        marks.push((format!("user-{user}"), "hers"));
    } else {
        let rest = key.strip_prefix("project-permissions-").ok_or("no set")?;
        let (user, project) = rest.split_once(':').ok_or("no project")?;
        marks.push((format!("user-{user}"), "hers"));
        marks.push((format!("project-{project}"), "its"));
    }
    let hour = Duration::from_secs(3_600);
    for (of, mark) in &marks {
        let mark_key = format!("{PERMISSION_MARK_KEYS_START}{of}");
        cache.set(&mark_key, mark.to_string(), hour).await?;
    }
    let names: Vec<&str> = marks.iter().map(|(_, mark)| *mark).collect();
    let mut set: Value = serde_json::from_str(set)?;
    set["marks"] = json!(names.join("."));
    cache.set(key, set.to_string(), hour).await?;
    Ok(())
}

fn sorted_labels(mut value: Value) -> Value {
    if let Some(rows) = value.get_mut("permissions").and_then(Value::as_array_mut) {
        for row in rows {
            if let Some(labels) = row.get_mut("labelIds").and_then(Value::as_array_mut) {
                labels.sort_by_key(|label| label["value"].as_str().map(str::to_string));
            }
        }
    }
    value
}

#[tokio::test]
async fn a_fresh_resolver_signs_with_the_secret_node_signs_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = PgAuthResolver::new(pool.clone(), settings()).await?;
    assert_eq!(resolver.signing_key(), SECRET);
    Ok(())
}

fn rule_of(rule: &Value) -> SessionLengthRule {
    SessionLengthRule {
        length_in_minutes: rule["lengthInMinutes"].as_i64(),
        idle_timeout_in_minutes: rule["idleTimeoutInMinutes"].as_i64(),
    }
}

fn lengths_of(lengths: &Value) -> SessionLengths {
    SessionLengths {
        standard: rule_of(&lengths["standard"]),
        sso: rule_of(&lengths["sso"]),
    }
}

/// Session lengths as Enterprise Edition gives them (`EnterpriseEdition.getUserSessionLengths`,
/// which Node's run stood in for the same way).
#[derive(Debug)]
struct FixedLengths(SessionLengths);

#[async_trait]
impl SessionLengthSource for FixedLengths {
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        Ok(Some(self.0))
    }
}

#[tokio::test]
async fn a_session_past_its_length_is_refused_as_node_refuses_it() -> TestResult {
    let answers = answers()?;
    let node = &answers["sessionsWithLengths"];
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS))
        .with_session_lengths(Arc::new(FixedLengths(lengths_of(&node["lengths"]))));
    for case in list(node, "sessions")? {
        let name = text(case, "name")?;
        let token = joined(&case["token"])?;
        assert_eq!(
            rust_session(&resolver, &token).await?,
            node_session(&case["session"]),
            "{name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_master_api_key_answers_as_node_in_every_way_it_is_stored() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let master_key = "5e000000-0000-4000-8000-0000000000ff";
    let hash_under = r#"encode(sha256(convert_to($1 || '5e000000-0000-4000-8000-0000000000ff', 'UTF8')), 'hex')"#;
    for case in list(&answers, "masterKeys")? {
        let name = text(case, "name")?;
        match name {
            "turned off" => {
                sqlx::query(r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = false"#)
                    .execute(&pool)
                    .await?;
            }
            "turned on, stored as written in upper case" => {
                sqlx::query(
                    r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = true, "masterApiKey" = upper($1)"#,
                )
                .bind(master_key)
                .execute(&pool)
                .await?;
            }
            "stored under the previous secret" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "GlobalConfig" SET "masterApiKey" = {hash_under}"#
                )))
                .bind(PREVIOUS_SECRET)
                .execute(&pool)
                .await?;
            }
            "empty" => {
                sqlx::query(r#"UPDATE "GlobalConfig" SET "masterApiKey" = ''"#)
                    .execute(&pool)
                    .await?;
            }
            "with no master admin" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "GlobalConfig" SET "masterApiKey" = {hash_under}"#
                )))
                .bind(SECRET)
                .execute(&pool)
                .await?;
                sqlx::query(r#"UPDATE "User" SET "isMasterAdmin" = false"#)
                    .execute(&pool)
                    .await?;
            }
            other => return Err(format!("no such state: {other}").into()),
        }
        // Node's run forgot the key and the master admin it had read; a resolver of its own
        // has read neither.
        let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
        let mut input = AuthRequestInput::default();
        input
            .headers
            .insert("apikey", HeaderValue::from_static(master_key));
        assert_eq!(
            rust_api_key_answer(authenticate_request(&resolver, &input).await),
            node_api_key_answer(&case["node"]),
            "{name}"
        );
        let (current, written): (bool, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "masterApiKey" = {hash_under}, "masterApiKey" = upper('5e000000-0000-4000-8000-0000000000ff') FROM "GlobalConfig""#
        )))
        .bind(SECRET)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            json!({ "current": current, "written": written }),
            case["storedAfter"],
            "{name}"
        );
    }
    Ok(())
}

pub(super) const ALICE: &str = "a0000000-0000-4000-8000-000000000001";
const BOB: &str = "a0000000-0000-4000-8000-000000000002";
pub(super) const ADMIN: &str = "a0000000-0000-4000-8000-000000000003";
const OLD_ADMIN: &str = "a0000000-0000-4000-8000-000000000004";
const ERIN: &str = "a0000000-0000-4000-8000-000000000007";
pub(super) const ACME: &str = "b0000000-0000-4000-8000-000000000001";
pub(super) const SSO_PROJECT: &str = "b0000000-0000-4000-8000-000000000003";
const FREE_PROJECT: &str = "b0000000-0000-4000-8000-000000000005";
const MASTER_KEY: &str = "5e000000-0000-4000-8000-0000000000ff";

pub(super) fn session_id(n: u8) -> String {
    format!("60000000-0000-4000-8000-0000000000{n:02x}")
}

/// An access change as another server announces it.
fn announced(change: Value) -> String {
    json!({ "origin": "another-server", "change": change }).to_string()
}

pub(super) async fn run(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// Who the master API key acts as, or `None` when it is refused.
pub(super) async fn master_key_user(
    resolver: &PgAuthResolver,
) -> Result<Option<String>, Box<dyn Error>> {
    Ok(
        match resolver
            .resolve_api_key(Uuid::parse_str(MASTER_KEY)?)
            .await?
        {
            Some(ResolvedApiKey::Master {
                master_admin_user_id,
            }) => master_admin_user_id,
            Some(other) => return Err(format!("not the master key: {other:?}").into()),
            None => None,
        },
    )
}

pub(super) fn permission_names(
    permission: Option<ou_db_pg::UserTenantAccessPermission>,
) -> Vec<String> {
    let mut names: Vec<String> = permission
        .map(|permission| permission.permissions)
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.permission)
        .collect();
    names.sort();
    names
}

/// The SSO cookie of a sign-in Node signed.
pub(super) fn sso_cookie(name: &str, project_id: &str) -> Result<HeaderMap, Box<dyn Error>> {
    let answers = answers()?;
    let token = joined(&answers["ssoTokens"][name])?;
    let mut headers = HeaderMap::new();
    let cookie = if project_id.is_empty() {
        format!("global-sso-token={token}")
    } else {
        format!("sso-{project_id}={token}")
    };
    headers.insert("cookie", HeaderValue::from_str(&cookie)?);
    Ok(headers)
}

#[tokio::test]
async fn sessions_and_accounts_another_server_changes_are_read_again_here() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = Arc::new(resolver_on(&pool, FixedClock::at(NOW_MS)));

    // A session this server knows of, ended elsewhere: refused at once, its row unread.
    let alice = session_for(ALICE, &session_id(1), false);
    assert!(resolver.resolve_user_session(&alice).await.is_ok());
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "SessionsEnded", "sessionIds": [session_id(1)] })
    )));
    assert!(resolver.resolve_user_session(&alice).await.is_err());
    // One it does not know of is read when it is next presented.
    let erin = session_for(ERIN, &session_id(6), false);
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "SessionsEnded", "sessionIds": [session_id(6)] })
    )));
    assert!(resolver.resolve_user_session(&erin).await.is_ok());

    // Every session of a person ended: those held as live are read again.
    let admin = session_for(ADMIN, &session_id(4), true);
    assert!(resolver.resolve_user_session(&admin).await.is_ok());
    run(
        &pool,
        r#"UPDATE "UserSession" SET "isRevoked" = true WHERE "_id" = '60000000-0000-4000-8000-000000000004'"#,
    )
    .await?;
    assert!(
        resolver.resolve_user_session(&admin).await.is_ok(),
        "held as live for a minute"
    );
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "SessionsEnded", "userId": ADMIN })
    )));
    assert!(resolver.resolve_user_session(&admin).await.is_err());
    assert!(
        resolver.resolve_user_session(&alice).await.is_err(),
        "one held as ended stays ended"
    );

    // A session being read when it ends: the read answers as it found the row, and the
    // session is held as ended from then on.
    run(
        &pool,
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
        VALUES ('60000000-0000-4000-8000-000000000007', 1, 'a0000000-0000-4000-8000-000000000007', 'refresh-7', '2026-12-31T00:00:00Z', false)"#,
    )
    .await?;
    let erin_elsewhere = session_for(ERIN, &session_id(7), false);
    let mut lock = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "UserSession" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *lock)
        .await?;
    let reading = {
        let resolver = resolver.clone();
        let token = erin_elsewhere.clone();
        tokio::spawn(async move { resolver.resolve_user_session(&token).await.is_ok() })
    };
    until_a_statement_waits(&pool).await?;
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "SessionsEnded", "sessionIds": [session_id(7).to_uppercase()] })
    )));
    lock.commit().await?;
    assert!(tokio::time::timeout(Duration::from_secs(30), reading).await??);
    assert!(resolver
        .resolve_user_session(&erin_elsewhere)
        .await
        .is_err());
    // A blocked person's session is not looked at: they are answered as blocked.
    let bob = session_for(BOB, &session_id(3), false);
    assert!(resolver.resolve_user_session(&bob).await.is_ok());
    assert!(resolver.is_user_blocked(BOB).await?);

    // An account blocked elsewhere is read again; so is who the master admin is.
    assert!(!resolver.is_user_blocked(ALICE).await?);
    assert_eq!(master_key_user(&resolver).await?.as_deref(), Some(ADMIN));
    run(
        &pool,
        r#"UPDATE "User" SET "isBlocked" = true WHERE "_id" = 'a0000000-0000-4000-8000-000000000001'"#,
    )
    .await?;
    run(
        &pool,
        r#"UPDATE "User" SET "isMasterAdmin" = false WHERE "_id" = 'a0000000-0000-4000-8000-000000000003'"#,
    )
    .await?;
    assert!(!resolver.is_user_blocked(ALICE).await?, "kept for a minute");
    assert_eq!(master_key_user(&resolver).await?.as_deref(), Some(ADMIN));
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "AccountChanged", "userId": ALICE.to_uppercase() })
    )));
    assert!(resolver.is_user_blocked(ALICE).await?);
    assert_eq!(
        master_key_user(&resolver).await?.as_deref(),
        Some(OLD_ADMIN)
    );

    // The master API key turned off elsewhere.
    run(
        &pool,
        r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = false"#,
    )
    .await?;
    assert!(resolver
        .resolve_api_key(Uuid::parse_str(MASTER_KEY)?)
        .await?
        .is_some());
    assert!(resolver.apply_access_change(&announced(json!({ "kind": "MasterApiKeyChanged" }))));
    assert!(resolver
        .resolve_api_key(Uuid::parse_str(MASTER_KEY)?)
        .await?
        .is_none());

    // What is not of a shape Node knows changes nothing.
    assert!(!resolver.apply_access_change("not json"));
    assert!(!resolver.apply_access_change("[]"));
    assert!(!resolver.apply_access_change(&announced(json!({ "kind": "AccountChanged" }))));
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "ProjectUsageChanged", "projectId": ACME })
    )));
    Ok(())
}

#[tokio::test]
async fn permissions_another_server_changes_are_read_again_here() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(valkey.clone());
    let alice_in_acme = format!("project-permissions-{ALICE}:{ACME}");

    // A person's permissions in a project: the writer refreshed Valkey; this server's own
    // copy is forgotten.
    let before = permission_names(resolver.get_user_tenant_permissions(ALICE, ACME).await?);
    assert!(before.contains(&"ReadIncident".to_string()), "{before:?}");
    run(
        &pool,
        r#"DELETE FROM "TeamPermission" WHERE "permission" = 'ReadIncident'"#,
    )
    .await?;
    valkey.delete(&alice_in_acme).await?;
    assert_eq!(
        permission_names(resolver.get_user_tenant_permissions(ALICE, ACME).await?),
        before,
        "kept here for a while"
    );
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "PermissionsChanged", "userId": ALICE, "projectId": ACME })
    )));
    let after = permission_names(resolver.get_user_tenant_permissions(ALICE, ACME).await?);
    assert!(!after.contains(&"ReadIncident".to_string()), "{after:?}");

    // Every project of a person: their teams are read again too.
    let teams = resolver.get_user_team_ids(ALICE, ACME).await?;
    run(
        &pool,
        r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = 'a0000000-0000-4000-8000-000000000001' AND "teamId" = 'd0000000-0000-4000-8000-000000000002'"#,
    )
    .await?;
    assert_eq!(resolver.get_user_team_ids(ALICE, ACME).await?, teams);
    run(
        &pool,
        r#"DELETE FROM "TeamPermission" WHERE "permission" = 'CreateIncident'"#,
    )
    .await?;
    valkey.delete(&alice_in_acme).await?;
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "PermissionsChanged", "userId": ALICE })
    )));
    let fewer = resolver.get_user_team_ids(ALICE, ACME).await?;
    assert_eq!(fewer.len() + 1, teams.len(), "{fewer:?} {teams:?}");
    assert!(
        !permission_names(resolver.get_user_tenant_permissions(ALICE, ACME).await?)
            .contains(&"CreateIncident".to_string())
    );

    // Everyone in a project.
    let admin_in_acme = format!("project-permissions-{ADMIN}:{ACME}");
    let admin_before = permission_names(resolver.get_user_tenant_permissions(ADMIN, ACME).await?);
    assert!(
        !admin_before.contains(&"ReadStatusPage".to_string()),
        "{admin_before:?}"
    );
    run(
        &pool,
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
        VALUES ('f0000000-0000-4000-8000-0000000000aa', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'ReadStatusPage', false, 'All')"#,
    )
    .await?;
    valkey.delete(&admin_in_acme).await?;
    assert_eq!(
        permission_names(resolver.get_user_tenant_permissions(ADMIN, ACME).await?),
        admin_before,
        "kept here for a while"
    );
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "PermissionsChanged", "projectId": ACME })
    )));
    assert!(
        permission_names(resolver.get_user_tenant_permissions(ADMIN, ACME).await?)
            .contains(&"ReadStatusPage".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn sign_in_rules_another_server_changes_are_read_again_here() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    let requires_sso = |project: Option<ou_base_api::ProjectAuthState>| {
        project.is_some_and(|project| project.requires_sso)
    };

    // A project's own rule, and its providers.
    assert!(!requires_sso(resolver.get_project(ACME).await?));
    let signed_in = sso_cookie("aliceOnSso", SSO_PROJECT)?;
    assert_eq!(
        resolver
            .check_project_sso(ALICE, SSO_PROJECT, &signed_in)
            .await?,
        SsoCheckStatus::Satisfied
    );
    run(
        &pool,
        r#"UPDATE "Project" SET "requireSsoForLogin" = true WHERE "_id" = 'b0000000-0000-4000-8000-000000000001'"#,
    )
    .await?;
    run(&pool, r#"UPDATE "ProjectSSO" SET "isEnabled" = false"#).await?;
    assert!(!requires_sso(resolver.get_project(ACME).await?));
    assert_eq!(
        resolver
            .check_project_sso(ALICE, SSO_PROJECT, &signed_in)
            .await?,
        SsoCheckStatus::Satisfied
    );
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "SignInRulesChanged", "projectId": ACME })
    )));
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "SignInRulesChanged", "projectId": SSO_PROJECT })
    )));
    assert!(requires_sso(resolver.get_project(ACME).await?));
    assert_ne!(
        resolver
            .check_project_sso(ALICE, SSO_PROJECT, &signed_in)
            .await?,
        SsoCheckStatus::Satisfied
    );

    // The server's rule, and its providers.
    assert!(!requires_sso(resolver.get_project(FREE_PROJECT).await?));
    let global = sso_cookie("aliceGlobalOidc", "")?;
    assert_eq!(
        resolver.check_project_sso(ALICE, ACME, &global).await?,
        SsoCheckStatus::Satisfied
    );
    run(
        &pool,
        r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#,
    )
    .await?;
    run(&pool, r#"UPDATE "GlobalOIDC" SET "isEnabled" = false"#).await?;
    assert!(!requires_sso(resolver.get_project(FREE_PROJECT).await?));
    assert_eq!(
        resolver.check_project_sso(ALICE, ACME, &global).await?,
        SsoCheckStatus::Satisfied
    );
    assert!(resolver.apply_access_change(&announced(json!({ "kind": "SignInRulesChanged" }))));
    assert!(requires_sso(resolver.get_project(FREE_PROJECT).await?));
    assert_ne!(
        resolver.check_project_sso(ALICE, ACME, &global).await?,
        SsoCheckStatus::Satisfied
    );

    // A project blocked elsewhere.
    let blocked = |project: Option<ou_base_api::ProjectAuthState>| {
        project.is_some_and(|project| project.is_blocked)
    };
    assert!(!blocked(resolver.get_project(FREE_PROJECT).await?));
    run(
        &pool,
        r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = 'b0000000-0000-4000-8000-000000000005'"#,
    )
    .await?;
    assert!(!blocked(resolver.get_project(FREE_PROJECT).await?));
    assert!(resolver.apply_access_change(&announced(
        json!({ "kind": "ProjectBlockChanged", "projectId": FREE_PROJECT })
    )));
    assert!(blocked(resolver.get_project(FREE_PROJECT).await?));
    Ok(())
}

/// Session lengths that count how often they are forgotten.
/// Session lengths that end a session an hour after it signed in, counting how often they are
/// asked for; or, while it holds any, the error the source gives in their stead.
#[derive(Debug, Default)]
struct CountedLengths {
    asked: AtomicUsize,
    failures: std::sync::Mutex<Vec<AuthError>>,
}

#[async_trait]
impl SessionLengthSource for CountedLengths {
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self
            .failures
            .lock()
            .map_err(|error| AuthError::Internal(error.to_string()))?
            .pop()
        {
            return Err(error);
        }
        Ok(Some(SessionLengths {
            standard: SessionLengthRule {
                length_in_minutes: Some(60),
                idle_timeout_in_minutes: None,
            },
            sso: SessionLengthRule::default(),
        }))
    }
}

/// An access token of a session that signed in `minutes_ago`, read at `NOW_MS`.
fn signed_in(minutes_ago: i64) -> String {
    sign_session_token(
        SECRET,
        &SessionTokenFields {
            user_id: ALICE.into(),
            email: "alice@example.com".into(),
            name: "Alice".into(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session_id(1),
            signed_in_at_ms: Some(NOW_MS - minutes_ago * 60_000),
            last_active_at_ms: None,
        },
        NOW_MS / 1000 - 60,
        900,
    )
}

/// The lengths are asked of their source on every request, so a change to them holds from the
/// next one; the change announced changes nothing else here (the source keeps its own copy).
#[tokio::test]
async fn session_lengths_are_asked_on_every_request() -> TestResult {
    let lengths = Arc::new(CountedLengths::default());
    let resolver =
        PgAuthResolver::with_signing_key(closed_pool().await?, settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS))
            .with_session_lengths(lengths.clone());
    let ended = signed_in(61);
    for asked in 1..=2 {
        assert!(matches!(
            resolver.resolve_user_session(&ended).await,
            Err(DbError::NotAuthenticated(_))
        ));
        assert_eq!(lengths.asked.load(Ordering::SeqCst), asked);
    }
    let message = announced(json!({ "kind": "SessionLengthsChanged" }));
    assert!(resolver.apply_access_change(&message));
    let without =
        PgAuthResolver::with_signing_key(closed_pool().await?, settings(), SECRET.to_string());
    assert!(without.apply_access_change(&message));
    Ok(())
}

/// Lengths their source cannot give refuse the request with its error (`getSessionLengthEndReason`
/// throws, and the middleware sends what it threw): never a pass.
#[tokio::test]
async fn session_lengths_that_cannot_be_read_refuse_the_request() -> TestResult {
    ou_testkit::trace_everything();
    let failures = [
        (
            AuthError::BadData("bad".into()),
            DbError::BadData("bad".into()),
        ),
        (
            AuthError::NotAuthenticated("who".into()),
            DbError::NotAuthenticated("who".into()),
        ),
        (
            AuthError::Forbidden("no".into()),
            DbError::Forbidden("no".into()),
        ),
        (
            AuthError::NotFound("gone".into()),
            DbError::NotFound("gone".into()),
        ),
        (
            AuthError::Conflict("both".into()),
            DbError::Conflict("both".into()),
        ),
        (
            AuthError::NotAuthorized("may not".into()),
            DbError::NotAuthorized("may not".into()),
        ),
        (
            AuthError::TooManyRequests("slow".into()),
            DbError::TooManyRequests("slow".into()),
        ),
        (
            AuthError::Internal("broke".into()),
            DbError::Database("broke".into()),
        ),
        (
            AuthError::ServiceUnavailable("away".into()),
            DbError::ServiceUnavailable("away".into()),
        ),
        // A refusal thrown, whatever it says of when to come back, is the refusal.
        (
            AuthError::thrown(AuthError::TooManyRequests("later".into()), Some(9)),
            DbError::TooManyRequests("later".into()),
        ),
    ];
    let lengths = Arc::new(CountedLengths::default());
    let resolver =
        PgAuthResolver::with_signing_key(closed_pool().await?, settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS))
            .with_session_lengths(lengths.clone());
    let live = signed_in(30);
    for (failure, answer) in failures {
        lengths
            .failures
            .lock()
            .map_err(|error| error.to_string())?
            .push(failure);
        let refused = resolver.resolve_user_session(&live).await;
        assert_eq!(
            format!("{refused:?}"),
            format!("{:?}", Err::<(), _>(answer))
        );
    }
    // Once they can be read, the live session goes on to be looked up (here, in a database that
    // does not answer).
    assert!(matches!(
        resolver.resolve_user_session(&live).await,
        Err(DbError::Database(_))
    ));
    Ok(())
}

/// A channel the test speaks on.
struct Channel(std::sync::Mutex<Option<mpsc::Receiver<String>>>);

#[async_trait]
impl PubSubBackend for Channel {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        Ok(())
    }

    async fn subscribe(&self, channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        assert_eq!(channel, ACCESS_CHANGES_CHANNEL);
        self.0
            .lock()
            .map_err(|error| CacheError::Backend(error.to_string()))?
            .take()
            .ok_or_else(|| CacheError::Backend("subscribed once already".to_string()))
    }
}

fn channel() -> (mpsc::Sender<String>, Channel) {
    let (sender, receiver) = mpsc::channel(8);
    (sender, Channel(std::sync::Mutex::new(Some(receiver))))
}

#[tokio::test]
async fn the_resolver_hears_the_changes_other_servers_announce() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = Arc::new(resolver_on(&pool, FixedClock::at(NOW_MS)));
    let (announce, heard) = channel();
    let listening = resolver.listen_for_access_changes(&heard).await?;
    assert!(
        resolver.listen_for_access_changes(&heard).await.is_err(),
        "a subscription refused is told"
    );

    assert!(master_key_user(&resolver).await?.is_some());
    run(
        &pool,
        r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = false"#,
    )
    .await?;
    announce
        .send(announced(json!({ "kind": "MasterApiKeyChanged" })))
        .await?;
    tokio::time::timeout(Duration::from_secs(30), async {
        while resolver
            .resolve_api_key(Uuid::parse_str(MASTER_KEY)?)
            .await?
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<(), Box<dyn Error>>(())
    })
    .await??;
    // The subscription ends: so does the task.
    drop(announce);
    tokio::time::timeout(Duration::from_secs(30), listening).await??;

    // The resolver is gone: the task ends at the next message.
    let (announce, heard) = channel();
    let listening = resolver.listen_for_access_changes(&heard).await?;
    drop(resolver);
    announce
        .send(announced(json!({ "kind": "MasterApiKeyChanged" })))
        .await?;
    tokio::time::timeout(Duration::from_secs(30), listening).await??;
    Ok(())
}

#[tokio::test]
async fn an_installation_without_a_secret_of_its_own_signs_with_the_key_it_keeps() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let with_secret = |secret: Option<&str>| PgAuthSettings {
        encryption_secret: secret.map(str::to_string),
        ..settings()
    };
    let first = PgAuthResolver::new(pool.clone(), with_secret(None)).await?;
    let key = first.signing_key().to_string();
    assert!(is_well_formed_installation_key(&key), "{key}");
    assert!(first.is_mcp_oauth_enabled().await && first.is_enterprise_edition().await);
    // Every app that starts later reads the same key; a placeholder is no secret of its own.
    for placeholder in ["secret", "  ", "please-change-this-to-random-value"] {
        let later = PgAuthResolver::new(pool.clone(), with_secret(Some(placeholder))).await?;
        assert_eq!(later.signing_key(), key, "{placeholder}");
    }
    let stored: String =
        sqlx::query_scalar(r#"SELECT "signingKey" FROM "InstanceTokenSigningKey""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, key);
    // A row someone damaged is never signed with.
    sqlx::query(r#"UPDATE "InstanceTokenSigningKey" SET "signingKey" = upper("signingKey")"#)
        .execute(&pool)
        .await?;
    let damaged = PgAuthResolver::new(pool.clone(), with_secret(None)).await;
    assert!(
        matches!(&damaged, Err(DbError::Database(message)) if message.contains("InstanceTokenSigningKey")),
        "{damaged:?}"
    );
    // A database that cannot be reached is a 500.
    pool.close().await;
    let unreachable = PgAuthResolver::new(pool, with_secret(None)).await;
    assert!(
        matches!(&unreachable, Err(DbError::Database(_))),
        "{unreachable:?}"
    );
    Ok(())
}

/// A member's set as Valkey keeps it, with one row their first team gave.
fn kept_tenant_set(project_id: &str) -> String {
    json!({
        "projectId": { "_type": "ObjectID", "value": project_id },
        "permissions": [{
            "permission": "ReadIncident",
            "labelIds": [],
            "isBlockPermission": false,
            "scope": "All",
            "teamId": { "_type": "ObjectID", "value": "d0000000-0000-4000-8000-000000000001" },
            "_type": "UserPermission",
        }],
        "isBlockPermission": false,
        "_type": "UserTenantAccessPermission",
        "permissionRowsVersion": 1_809_359_210_000_i64,
    })
    .to_string()
}

#[tokio::test]
async fn a_kept_set_of_a_project_the_global_set_does_not_list_is_built_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(valkey.clone());
    let no_projects = r#"{"projectIds":[],"globalPermissions":["CurrentUser"],"_type":"UserGlobalAccessPermission"}"#;

    // Still a member: her set is built again from her teams, and her global set with it.
    let kept = format!("project-permissions-{ALICE}:{ACME}");
    keep_set(valkey.as_ref(), &kept, &kept_tenant_set(ACME)).await?;
    keep_set(valkey.as_ref(), &format!("user-{ALICE}"), no_projects).await?;
    let names = permission_names(resolver.get_user_tenant_permissions(ALICE, ACME).await?);
    assert!(names.contains(&"CreateIncident".to_string()), "{names:?}");
    let global = valkey
        .get(&format!("user-{ALICE}"))
        .await?
        .ok_or("her global set is kept")?;
    assert!(global.contains(ACME), "{global}");

    // No longer a member: no set, and the one kept is dropped.
    let kept = format!("project-permissions-{ERIN}:{ACME}");
    keep_set(valkey.as_ref(), &kept, &kept_tenant_set(ACME)).await?;
    keep_set(valkey.as_ref(), &format!("user-{ERIN}"), no_projects).await?;
    assert!(resolver
        .get_user_tenant_permissions(ERIN, ACME)
        .await?
        .is_none());
    assert_eq!(valkey.get(&kept).await?, None);
    Ok(())
}

/// What answering for keys writes: keys stamped used, credentials still to hash again, and how
/// the key stored under the previous secret is stored.
async fn what_keys_left_written(pool: &PgPool) -> Result<(i64, i64, String), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM "ApiKey" WHERE "lastUsedAt" IS NOT NULL),
            (SELECT count(*) FROM "EncryptionSecretPendingRehash"),
            (SELECT "apiKey" FROM "ApiKey" WHERE "_id" = '90000000-0000-4000-8000-000000000006')"#,
    )
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn keys_are_answered_as_node_answers_them_whatever_fails_or_is_left_out() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let deploy_bot = key_case(&answers, "Acme's deploy bot")?;
    let deploy_key = text(deploy_bot, "key")?;
    let rotated = key_case(&answers, "under the previous secret")?;

    // A database that takes no writes (a replica, say): keys are still found and answered.
    // What is written on the way (taking a key off those still to hash again, hashing one
    // again, stamping lastUsedAt) fails, is logged, and is tried when the key comes again.
    let replica = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(
            (*pool.connect_options())
                .clone()
                .options([("default_transaction_read_only", "on")]),
        )
        .await?;
    let before = what_keys_left_written(&pool).await?;
    let on_replica = resolver_on(&replica, FixedClock::at(NOW_MS));
    for case in [deploy_bot, rotated] {
        assert_eq!(
            answer_to_key(&on_replica, text(case, "key")?).await?,
            node_api_key_answer(&case["node"]),
            "{}",
            text(case, "name")?
        );
    }
    assert_eq!(what_keys_left_written(&pool).await?, before);

    // Without billing (BILLING_ENABLED off) no plan is read; without Valkey a key's
    // permissions are read with no generation to tell them apart.
    let unbilled = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            billing_enabled: false,
            ..settings()
        },
        SECRET.to_string(),
    )
    .with_clock(FixedClock::at(NOW_MS));
    let acme = unbilled.get_project(ACME).await?.ok_or("Acme is there")?;
    assert!(acme.current_plan.is_none());
    assert!(!acme.is_subscription_unpaid);
    assert_eq!(
        answer_to_key(&unbilled, deploy_key).await?,
        node_api_key_answer(&deploy_bot["node"])
    );

    // A key kept (a minute, once found) that expires meanwhile is looked up again once it
    // has, and refused as Node refuses an expired key (ApiKeyService.findApiKey).
    run(
        &pool,
        r#"UPDATE "ApiKey" SET "expiresAt" = '2026-12-01T00:00:30Z' WHERE "_id" = '90000000-0000-4000-8000-000000000001'"#,
    )
    .await?;
    let clock = FixedClock::at(NOW_MS);
    let resolver = resolver_on(&pool, clock.clone());
    assert_eq!(
        answer_to_key(&resolver, deploy_key).await?,
        node_api_key_answer(&deploy_bot["node"])
    );
    clock.set(NOW_MS + 31_000);
    assert_eq!(
        answer_to_key(&resolver, deploy_key).await?,
        node_api_key_answer(&key_case(&answers, "expired")?["node"])
    );
    // Whether any key is still stored as it was written is asked again a minute on.
    clock.set(NOW_MS + 92_000);
    let unknown = key_case(&answers, "no key at all")?;
    assert_eq!(
        answer_to_key(&resolver, text(unknown, "key")?).await?,
        node_api_key_answer(&unknown["node"])
    );
    Ok(())
}

#[tokio::test]
async fn sets_and_sign_ins_are_answered_as_node_answers_them_when_a_store_is_left_out_or_fails(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);

    // Without Valkey, a person's projects and their set in a project are each kept here
    // thirty seconds. A set kept for a project their projects, read again, no longer list is
    // dropped, and they hold none there (AccessTokenService.getUserTenantAccessPermission).
    let clock = FixedClock::at(NOW_MS);
    let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(clock.clone());
    let projects = resolver.get_user_global_permissions(ALICE).await?;
    assert!(projects.project_ids.iter().any(|id| id == ACME));
    clock.set(NOW_MS + 20_000);
    assert!(resolver
        .get_user_tenant_permissions(ALICE, ACME)
        .await?
        .is_some());
    run(
        &pool,
        &format!(
            r#"UPDATE "TeamMember" SET "deletedAt" = '2026-12-01T00:00:25Z' WHERE "userId" = '{ALICE}' AND "projectId" = '{ACME}'"#
        ),
    )
    .await?;
    clock.set(NOW_MS + 31_000);
    assert!(resolver
        .get_user_tenant_permissions(ALICE, ACME)
        .await?
        .is_none());

    // A project's provider that cannot be read: its error is the answer when nothing else
    // lets them in (UserMiddleware.isSsoSatisfiedForProject throws it).
    run(
        &pool,
        r#"ALTER TABLE "ProjectSSO" RENAME TO "ProjectSSOUnread""#,
    )
    .await?;
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    let signed_in = sso_cookie("aliceOnSso", SSO_PROJECT)?;
    let answer = resolver
        .check_project_sso(ALICE, SSO_PROJECT, &signed_in)
        .await;
    assert!(matches!(answer, Err(DbError::Database(_))), "{answer:?}");
    Ok(())
}

#[tokio::test]
async fn a_message_that_is_no_object_is_left_unread_as_node_leaves_it() -> TestResult {
    // RealtimeAccessChanges.receive drops JSON that is no object before reading its change.
    let resolver = PgAuthResolver::with_signing_key(
        PgPool::connect_lazy("postgres://nobody@localhost:1/none")?,
        settings(),
        SECRET.to_string(),
    );
    for message in ["5", "null", "\"MasterApiKeyChanged\"", "true"] {
        assert!(!resolver.apply_access_change(message), "{message}");
    }
    Ok(())
}

/// A channel that keeps what is published on it, or refuses it when told to.
#[derive(Default)]
struct Published {
    messages: std::sync::Mutex<Vec<String>>,
    refuses: std::sync::atomic::AtomicBool,
}

impl Published {
    fn messages(&self) -> Result<Vec<String>, Box<dyn Error>> {
        Ok(self
            .messages
            .lock()
            .map_err(|error| error.to_string())?
            .clone())
    }
}

#[async_trait]
impl PubSubBackend for Published {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        if self.refuses.load(Ordering::SeqCst) {
            return Err(CacheError::Backend("refused".to_string()));
        }
        assert_eq!(channel, ACCESS_CHANGES_CHANNEL);
        self.messages
            .lock()
            .map_err(|error| CacheError::Backend(error.to_string()))?
            .push(payload);
        Ok(())
    }

    async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("only published to".to_string()))
    }
}

/// A Valkey that keeps what it is given, and drops nothing.
struct KeepsEverything(LocalCacheBackend);

#[async_trait]
impl CacheBackend for KeepsEverything {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.0.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.0.set(key, value, ttl).await
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("refused".to_string()))
    }
}

/// What Node's run left in Valkey and published after one of its writes (`permissionWrites`).
fn node_write<'a>(answers: &'a Value, name: &str) -> Result<&'a Value, Box<dyn Error>> {
    list(answers, "permissionWrites")?
        .iter()
        .find(|write| write["name"] == json!(name))
        .ok_or_else(|| format!("Node made no write {name}").into())
}

/// A set Valkey keeps, as JSON with its labels in order and without the marks it counts under,
/// which Node did not have; null when none is kept.
fn kept_json(kept: Option<&str>) -> Result<Value, Box<dyn Error>> {
    let Some(text) = kept else {
        return Ok(Value::Null);
    };
    let mut set: Value = serde_json::from_str(text)?;
    if let Some(fields) = set.as_object_mut() {
        fields.remove("marks");
    }
    Ok(sorted_labels(set))
}

/// What Node's Valkey kept under `key` after a write of its run (`when` its `valkey` or
/// `keptBefore`).
fn node_kept(write: &Value, when: &str, key: &str) -> Result<Value, Box<dyn Error>> {
    match write[when].get(key) {
        Some(Value::Null) => kept_json(None),
        Some(Value::String(text)) => kept_json(Some(text)),
        _ => Err(format!("Node's run did not look at {key}").into()),
    }
}

/// What this server published from the `from`th message, its origin written as Node's run
/// writes its own.
fn published_since(
    published: &Published,
    origin: &str,
    from: usize,
) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(published
        .messages()?
        .iter()
        .skip(from)
        .map(|message| message.replace(origin, "{{origin}}"))
        .collect())
}

/// What Node's run published after a write.
fn node_published(write: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(list(write, "published")?
        .iter()
        .map(|message| message.as_str().map(str::to_string))
        .collect::<Option<Vec<String>>>()
        .ok_or("a message that is no text")?)
}

/// What a write here that changes someone's permissions leaves for every server, as Node's own
/// writes left it for the same rows: `TeamMemberService.refreshTokens` once a membership ended,
/// and `AccessTokenService.invalidateUserTenantAccessPermissions` once a team's permissions
/// changed. What Valkey keeps, and the messages published (`permissionWrites`).
#[tokio::test]
async fn permissions_changed_here_are_built_again_and_announced_as_node_does() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    let published = Arc::new(Published::default());
    let server = || {
        PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS))
            .with_shared_cache(valkey.clone())
    };
    let (here, there) = (server().with_announcements(published.clone()), server());
    let alice_keys = [
        format!("user-{ALICE}"),
        format!("project-permissions-{ALICE}:{ACME}"),
    ];
    let contractors_gave = ["CreateIncidentPublicNote", "DeleteIncident", "EditIncident"];

    // Alice leaves Contractors, here. Her set in Acme is built again without what Contractors
    // gave her (their blocks, and the custom role given to them), here and in Valkey.
    let before = permission_names(there.get_user_tenant_permissions(ALICE, ACME).await?);
    assert!(
        contractors_gave
            .iter()
            .all(|name| before.contains(&name.to_string())),
        "{before:?}"
    );
    let teams = there.get_user_team_ids(ALICE, ACME).await?;
    assert_eq!(here.get_user_team_ids(ALICE, ACME).await?, teams);
    run(
        &pool,
        r#"DELETE FROM "TeamMember" WHERE "_id" = 'e0000000-0000-4000-8000-000000000002'"#,
    )
    .await?;
    here.refresh_permissions_in_project(ALICE, ACME).await?;
    let node = node_write(&answers, "Alice leaves Contractors")?;
    for key in &alice_keys {
        assert_eq!(
            kept_json(valkey.get(key).await?.as_deref())?,
            node_kept(node, "valkey", key)?,
            "{key}"
        );
    }
    let messages = published.messages()?;
    let origin: Value = serde_json::from_str(messages.first().ok_or("nothing announced")?)?;
    let origin = origin["origin"].as_str().ok_or("no origin")?.to_string();
    Uuid::parse_str(&origin)?;
    assert_eq!(
        published_since(&published, &origin, 0)?,
        node_published(node)?
    );
    let after = permission_names(here.get_user_tenant_permissions(ALICE, ACME).await?);
    assert!(
        !after
            .iter()
            .any(|name| contractors_gave.contains(&name.as_str())),
        "{after:?}"
    );
    assert_eq!(
        here.get_user_team_ids(ALICE, ACME).await?.len() + 1,
        teams.len()
    );
    // Heard back here, it is not applied again; another server applies it, and answers from
    // the set built here.
    assert!(!here.apply_access_change(&messages[0]));
    assert_eq!(
        permission_names(there.get_user_tenant_permissions(ALICE, ACME).await?),
        before,
        "kept there until it hears"
    );
    assert!(there.apply_access_change(&messages[0]));
    assert_eq!(
        permission_names(there.get_user_tenant_permissions(ALICE, ACME).await?),
        after
    );
    assert_eq!(
        there.get_user_team_ids(ALICE, ACME).await?.len() + 1,
        teams.len()
    );

    // She leaves Acme: her set there is dropped, and her projects leave Acme out.
    run(
        &pool,
        r#"DELETE FROM "TeamMember" WHERE "userId" = 'a0000000-0000-4000-8000-000000000001' AND "projectId" = 'b0000000-0000-4000-8000-000000000001'"#,
    )
    .await?;
    here.refresh_permissions_in_project(ALICE, ACME).await?;
    let node = node_write(&answers, "Alice leaves Acme")?;
    for key in &alice_keys {
        assert_eq!(
            kept_json(valkey.get(key).await?.as_deref())?,
            node_kept(node, "valkey", key)?,
            "{key}"
        );
    }
    assert_eq!(
        published_since(&published, &origin, 1)?,
        node_published(node)?
    );
    assert!(here
        .get_user_tenant_permissions(ALICE, ACME)
        .await?
        .is_none());

    // Engineers are given a permission: the sets of the members named are dropped, each
    // project is announced once, and a server that hears forgets the sets it keeps there.
    let node = node_write(&answers, "Engineers are given a permission")?;
    let engineer_keys = [
        format!("project-permissions-{ADMIN}:{ACME}"),
        format!("project-permissions-{BOB}:{ACME}"),
        format!("project-permissions-{ADMIN}:{FREE_PROJECT}"),
    ];
    let admin_before = permission_names(there.get_user_tenant_permissions(ADMIN, ACME).await?);
    there.get_user_tenant_permissions(BOB, ACME).await?;
    for key in &engineer_keys {
        assert_eq!(
            kept_json(valkey.get(key).await?.as_deref())?,
            node_kept(node, "keptBefore", key)?,
            "{key}"
        );
    }
    run(
        &pool,
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
        VALUES ('f0000000-0000-4000-8000-0000000000aa', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'ReadStatusPage', false, 'All')"#,
    )
    .await?;
    let shouted = BOB.to_uppercase();
    here.forget_permissions_in_projects(&[
        (ADMIN, ACME),
        (BOB, ACME),
        (shouted.as_str(), ACME),
        (ADMIN, FREE_PROJECT),
    ])
    .await;
    for key in &engineer_keys {
        assert_eq!(
            kept_json(valkey.get(key).await?.as_deref())?,
            node_kept(node, "valkey", key)?,
            "{key}"
        );
    }
    assert_eq!(
        published_since(&published, &origin, 2)?,
        node_published(node)?
    );
    assert_eq!(
        permission_names(there.get_user_tenant_permissions(ADMIN, ACME).await?),
        admin_before,
        "kept there until it hears"
    );
    assert!(there.apply_access_change(&published.messages()?[2]));
    let admin_after = permission_names(there.get_user_tenant_permissions(ADMIN, ACME).await?);
    assert!(
        admin_after.contains(&"ReadStatusPage".to_string()),
        "{admin_after:?}"
    );
    Ok(())
}

/// A pool whose database never answers.
/// A Valkey that is away.
struct Away;

#[async_trait]
impl CacheBackend for Away {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Away("it is not connected".to_string()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Away("it is not connected".to_string()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Away("it is not connected".to_string()))
    }
}

/// Somebody added to a team, or taken out of one, while Valkey is away: the change is made and
/// told, as what Valkey keeps of it is deleted before anything reads it again.
#[tokio::test]
async fn permissions_can_be_changed_while_valkey_is_away() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let published = Arc::new(Published::default());
    let resolver = PgAuthResolver::with_signing_key(pool, settings(), SECRET.to_string())
        .with_shared_cache(Arc::new(Away))
        .with_announcements(published.clone());
    resolver.refresh_permissions_in_project(ALICE, ACME).await?;
    assert_eq!(published.messages()?.len(), 1);
    resolver
        .forget_permissions_in_projects(&[(ALICE, ACME)])
        .await;
    assert_eq!(published.messages()?.len(), 2);
    Ok(())
}

/// A key deleted on another server, which cannot tell this one while Valkey is away, is taken
/// here for a minute at most.
#[tokio::test]
async fn a_key_deleted_elsewhere_while_valkey_is_away_is_refused_a_minute_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let answers = answers()?;
    let nameless = key_case(&answers, "with no name")?;
    let key = text(nameless, "key")?;
    let taken = node_api_key_answer(&nameless["node"]);
    let clock = FixedClock::at(NOW_MS);
    let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(clock.clone())
        .with_shared_cache(Arc::new(Away));
    assert_eq!(answer_to_key(&resolver, key).await?, taken);
    run(
        &pool,
        r#"UPDATE "ApiKey" SET "deletedAt" = now() WHERE "_id" = '90000000-0000-4000-8000-00000000000a'"#,
    )
    .await?;
    clock.set(NOW_MS + 59_000);
    assert_eq!(answer_to_key(&resolver, key).await?, taken);
    clock.set(NOW_MS + 60_001);
    let unknown = key_case(&answers, "no key at all")?;
    assert_eq!(
        answer_to_key(&resolver, key).await?,
        node_api_key_answer(&unknown["node"])
    );
    Ok(())
}

async fn closed_pool() -> Result<PgPool, sqlx::Error> {
    let pool = PgPool::connect_lazy("postgres://nobody@localhost:1/none")?;
    pool.close().await;
    Ok(pool)
}

/// When the permissions cannot be built again, what is kept of them is dropped instead
/// (`clearCachedPermissions`, the fallback of Node's `TeamMemberService`), and the failure is
/// answered; a Valkey or a channel that fails is told, and the rest still happens.
#[tokio::test]
async fn when_a_store_fails_kept_permissions_are_dropped_or_the_failure_is_answered() -> TestResult
{
    ou_testkit::trace_everything();
    let published = Arc::new(Published::default());
    let hour = Duration::from_secs(3_600);
    let alice = format!("user-{ALICE}");
    let alice_in_acme = format!("project-permissions-{ALICE}:{ACME}");
    let resolver = || async {
        Ok::<_, sqlx::Error>(PgAuthResolver::with_signing_key(
            closed_pool().await?,
            settings(),
            SECRET.to_string(),
        ))
    };

    // The database does not answer: her sets are dropped from Valkey, every server is told,
    // and the failure is answered.
    let valkey = Arc::new(LocalCacheBackend::new(100));
    valkey.set(&alice, "{}".to_string(), hour).await?;
    valkey.set(&alice_in_acme, "{}".to_string(), hour).await?;
    let without_database = resolver()
        .await?
        .with_shared_cache(valkey.clone())
        .with_announcements(published.clone());
    let failed = without_database
        .refresh_permissions_in_project(ALICE, ACME)
        .await;
    assert!(matches!(&failed, Err(DbError::Database(_))), "{failed:?}");
    assert_eq!(valkey.get(&alice).await?, None);
    assert_eq!(valkey.get(&alice_in_acme).await?, None);
    assert_eq!(published.messages()?.len(), 1);

    // Nor does Valkey drop them: the failure is answered, and nothing is announced, as Node
    // announces only once both are dropped.
    let stubborn = Arc::new(KeepsEverything(LocalCacheBackend::new(100)));
    stubborn.set(&alice_in_acme, "{}".to_string(), hour).await?;
    let without_either = resolver()
        .await?
        .with_shared_cache(stubborn.clone())
        .with_announcements(published.clone());
    assert!(without_either
        .refresh_permissions_in_project(ALICE, ACME)
        .await
        .is_err());
    assert_eq!(published.messages()?.len(), 1);
    // A team's permissions change: the set Valkey keeps is told of, and the project is still
    // announced.
    without_either
        .forget_permissions_in_projects(&[(ALICE, ACME)])
        .await;
    assert_eq!(stubborn.get(&alice_in_acme).await?.as_deref(), Some("{}"));
    assert_eq!(published.messages()?.len(), 2);

    // Without Valkey, the sets are dropped here and every server is told.
    let without_valkey = resolver().await?.with_announcements(published.clone());
    assert!(without_valkey
        .refresh_permissions_in_project(ALICE, ACME)
        .await
        .is_err());
    without_valkey
        .forget_permissions_in_projects(&[(ALICE, ACME)])
        .await;
    assert_eq!(published.messages()?.len(), 4);

    // A channel that refuses is told of; the change still holds here.
    published.refuses.store(true, Ordering::SeqCst);
    without_valkey
        .forget_permissions_in_projects(&[(ALICE, ACME)])
        .await;
    assert_eq!(published.messages()?.len(), 4);

    // Without a channel, the changes hold here alone.
    let alone = resolver().await?;
    assert!(alone
        .refresh_permissions_in_project(ALICE, ACME)
        .await
        .is_err());
    alone.forget_permissions_in_projects(&[(ALICE, ACME)]).await;
    Ok(())
}

const CAROL: &str = "a0000000-0000-4000-8000-000000000005";

/// What Node's run made of a write that changes access (`accessWrites`).
fn access_write<'a>(answers: &'a Value, name: &str) -> Result<&'a Value, Box<dyn Error>> {
    list(answers, "accessWrites")?
        .iter()
        .find(|write| write["name"] == json!(name))
        .ok_or_else(|| format!("Node made no write {name}").into())
}

/// The sessions Node's run ended together, `count` of them: 501 ids, then the first again.
fn many_sessions(count: usize) -> Vec<String> {
    (1..=501)
        .cycle()
        .take(count)
        .map(|n| format!("61000000-0000-4000-8000-{n:012x}"))
        .collect()
}

/// What the Rust write that does what Node's `write` did announces: each change its hook or
/// route hands to `PgAuthResolver::announce`, in order.
fn announced_by(write: &str) -> Result<Vec<AccessChange>, Box<dyn Error>> {
    let sessions_ended =
        |user: Option<&str>, sessions: Option<Vec<String>>| AccessChange::SessionsEnded {
            user_id: user.map(str::to_string),
            session_ids: sessions,
        };
    let account = |user: &str| AccessChange::AccountChanged {
        user_id: user.to_string(),
    };
    let sign_in_rules = |project: Option<&str>| AccessChange::SignInRulesChanged {
        project_id: project.map(str::to_string),
    };
    Ok(match write {
        "A session is signed out" => vec![sessions_ended(None, Some(vec![session_id(1)]))],
        "An account is blocked" => vec![
            sessions_ended(None, Some(vec![session_id(6)])),
            sessions_ended(Some(ERIN), None),
            account(ERIN),
        ],
        "An account is made a master admin" => vec![account(CAROL)],
        "An account is deleted" => vec![account(ERIN), sessions_ended(Some(ERIN), None)],
        "A project is blocked" => vec![AccessChange::ProjectBlockChanged {
            project_id: FREE_PROJECT.to_string(),
        }],
        "A project stops asking for SSO" | "A project's SSO provider is turned off" => {
            vec![sign_in_rules(Some(SSO_PROJECT))]
        }
        "A server provider is turned off" | "The server asks for SSO" => {
            vec![sign_in_rules(None)]
        }
        "The master API key is turned off" => vec![AccessChange::MasterApiKeyChanged],
        "A master API key is made" => vec![
            AccessChange::MasterApiKeyChanged,
            AccessChange::MasterApiKeyChanged,
        ],
        "The session lengths change" => vec![AccessChange::SessionLengthsChanged],
        "501 sessions of one person end" => {
            vec![sessions_ended(Some(ALICE), Some(many_sessions(501)))]
        }
        "1000 sessions end" => vec![sessions_ended(None, Some(many_sessions(1000)))],
        "What a project uses changes" => vec![AccessChange::ProjectUsageChanged {
            project_id: ACME.to_string(),
        }],
        other => return Err(format!("no Rust write is known for {other}").into()),
    })
}

/// The next message `heard` carries from `origin`, its origin written as Node's run writes its
/// own; what other servers announce meanwhile on the shared channel is passed over.
async fn next_from(
    heard: &mut mpsc::Receiver<String>,
    origin: &str,
) -> Result<String, Box<dyn Error>> {
    let from = format!(r#"{{"origin":"{origin}","#);
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), heard.recv())
            .await?
            .ok_or("the subscription ended")?;
        if message.starts_with(&from) {
            return Ok(message.replace(origin, "{{origin}}"));
        }
    }
}

/// The messages the writes that change access publish on Valkey, as Node's writes published
/// them for the same rows (`accessWrites`): sign-outs and every other revocation, accounts
/// blocked, made master admins or deleted, projects blocked, sign-in rules, the master API key,
/// session lengths and project usage; many sessions in messages of 500.
#[tokio::test]
async fn access_changes_announced_here_are_nodes_messages_on_valkey() -> TestResult {
    let answers = answers()?;
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let mut heard = valkey.subscribe(ACCESS_CHANGES_CHANNEL).await?;
    let resolver = PgAuthResolver::with_signing_key(
        PgPool::connect_lazy("postgres://nobody@localhost:1/none")?,
        settings(),
        SECRET.to_string(),
    )
    .with_announcements(valkey.clone());
    let announcer: &dyn AccessChangeAnnouncer = &resolver;

    // Which server this is: the one whose message names a person no other server names.
    // Re-publish the probe until the Valkey subscription is live and delivers it, then
    // drain any duplicate probes in flight before asserting on `accessWrites`.
    let marker = || Uuid::new_v4().to_string();
    let first = marker();
    let origin = {
        let mut found: Option<String> = None;
        for _ in 0..50 {
            announcer
                .announce(AccessChange::PermissionsChanged {
                    user_id: Some(first.clone()),
                    project_id: None,
                })
                .await;
            let deadline = tokio::time::Instant::now() + Duration::from_millis(200);
            while let Ok(Some(message)) = tokio::time::timeout_at(deadline, heard.recv()).await {
                if message.contains(&first) {
                    let envelope: Value = serde_json::from_str(&message)?;
                    found = Some(text(&envelope, "origin")?.to_string());
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(50), heard.recv()).await
        {
        }
        found.ok_or("subscription to access-changes never became live")?
    };
    Uuid::parse_str(&origin)?;

    let writes = list(&answers, "accessWrites")?;
    assert_eq!(writes.len(), 15);
    for write in writes {
        let name = text(write, "name")?;
        assert_eq!(write["result"], json!({ "ok": null }), "{name}");
        for change in announced_by(name)? {
            announcer.announce(change).await;
        }
        let node = node_published(access_write(&answers, name)?)?;
        let mut rust = Vec::new();
        for _ in 0..node.len() {
            rust.push(next_from(&mut heard, &origin).await?);
        }
        assert_eq!(rust, node, "{name}");
    }
    // Nothing more was sent: the next message is the next change.
    let last = marker();
    announcer
        .announce(AccessChange::PermissionsChanged {
            user_id: None,
            project_id: Some(last.clone()),
        })
        .await;
    assert!(
        next_from(&mut heard, &origin).await?.contains(&last),
        "a message past Node's"
    );
    Ok(())
}

/// A channel that takes a message and never answers.
struct Unanswering;

#[async_trait]
impl PubSubBackend for Unanswering {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        std::future::pending().await
    }

    async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("only published to".to_string()))
    }
}

/// Waits, ten seconds at most, for `$heard` to hold, and answers whether it did.
macro_rules! once_heard {
    ($heard:expr) => {{
        let mut held = false;
        for _ in 0..500 {
            if $heard {
                held = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        held
    }};
}

/// A change a write here announces holds on this server at once (`RealtimeAccessChanges.apply`
/// before `publish`), and on every other server once it hears it; a Valkey that does not answer
/// holds the write a second at most, and the change still holds here.
#[tokio::test]
async fn a_change_announced_here_holds_here_at_once_and_on_every_server_that_hears_it() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let valkey = Arc::new(LocalCacheBackend::new(100));
    let here = resolver_on(&pool, FixedClock::at(NOW_MS)).with_announcements(valkey.clone());
    let there = Arc::new(resolver_on(&pool, FixedClock::at(NOW_MS)));
    let listening = there.listen_for_access_changes(valkey.as_ref()).await?;

    // Alice signs out: her session is refused here at once, and there once it hears.
    let alice = session_for(ALICE, &session_id(1), false);
    here.resolve_user_session(&alice).await?;
    there.resolve_user_session(&alice).await?;
    run(
        &pool,
        r#"UPDATE "UserSession" SET "isRevoked" = true WHERE "_id" = '60000000-0000-4000-8000-000000000001'"#,
    )
    .await?;
    here.announce(AccessChange::SessionsEnded {
        user_id: None,
        session_ids: Some(vec![session_id(1)]),
    })
    .await;
    assert!(here.resolve_user_session(&alice).await.is_err());
    assert!(once_heard!(there
        .resolve_user_session(&alice)
        .await
        .is_err()));

    // A master admin blocks Free.
    let blocked = |project: Option<ProjectAuthState>| project.is_some_and(|p| p.is_blocked);
    assert!(!blocked(here.get_project(FREE_PROJECT).await?));
    assert!(!blocked(there.get_project(FREE_PROJECT).await?));
    run(
        &pool,
        r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = 'b0000000-0000-4000-8000-000000000005'"#,
    )
    .await?;
    assert!(!blocked(there.get_project(FREE_PROJECT).await?), "kept");
    here.announce(AccessChange::ProjectBlockChanged {
        project_id: FREE_PROJECT.to_string(),
    })
    .await;
    assert!(blocked(here.get_project(FREE_PROJECT).await?));
    assert!(once_heard!(blocked(there.get_project(FREE_PROJECT).await?)));

    // The master API key is turned off, and Valkey does not answer: the write goes on within a
    // second, and the key is refused here.
    let stuck =
        resolver_on(&pool, FixedClock::at(NOW_MS)).with_announcements(Arc::new(Unanswering));
    assert!(master_key_user(&stuck).await?.is_some());
    run(
        &pool,
        r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = false"#,
    )
    .await?;
    tokio::time::timeout(
        Duration::from_secs(10),
        stuck.announce(AccessChange::MasterApiKeyChanged),
    )
    .await?;
    assert!(master_key_user(&stuck).await?.is_none());
    listening.abort();
    Ok(())
}

const NO_PLAN_PROJECT: &str = "b0000000-0000-4000-8000-000000000004";
const UNKNOWN_PLAN_PROJECT: &str = "b0000000-0000-4000-8000-000000000007";

/// A request in `project`, signed in with `token` or with nothing.
fn request_in(project: &str, token: Option<&str>) -> Result<AuthRequestInput, Box<dyn Error>> {
    let mut input = AuthRequestInput::default();
    input
        .headers
        .insert("projectid", HeaderValue::from_str(project)?);
    if let Some(token) = token {
        input.headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}"))?,
        );
    }
    Ok(input)
}

/// What Node's `getCurrentPlan` refused for `project`.
fn plan_refusal(answers: &Value, project: &str) -> Result<String, Box<dyn Error>> {
    let case = list(answers, "projects")?
        .iter()
        .find(|case| case["projectId"] == json!(project))
        .ok_or("no such project")?;
    Ok(text(&case["currentPlan"]["error"], "message")?.to_string())
}

/// A request held to its project's plan (billing on, made by one of the project's people, who is
/// no server admin) is refused as Node's `CommonAPI` refuses it when the plan cannot be told
/// (`CallerPlan.withPlan`): a project with no plan yet, or on a plan this server does not
/// define. Whoever is outside the project, signed in or not, is held to no plan of it, and so
/// learns nothing of one. A server admin is held to no plan either, nor is a request in no
/// project, nor anyone where billing is off. A refusal is never kept: once the project has a
/// plan, the next request is let in; a plan read is kept, as Node keeps it.
#[tokio::test]
async fn a_request_held_to_a_plan_that_cannot_be_told_is_refused_as_node_refuses_it() -> TestResult
{
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    // Alice is in both projects; Erin is in neither.
    for project in [NO_PLAN_PROJECT, UNKNOWN_PLAN_PROJECT] {
        sqlx::query(
            r#"WITH "team" AS (
                INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                VALUES (gen_random_uuid(), 1, $1::uuid, 'Everyone', $1)
                RETURNING "_id"
            )
            INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                "hasAcceptedInvitation")
            SELECT gen_random_uuid(), 1, $1::uuid, "_id", $2::uuid, true FROM "team""#,
        )
        .bind(project)
        .bind(ALICE)
        .execute(&pool)
        .await?;
    }
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    let alice = session_for(ALICE, &session_id(1), false);
    let erin = session_for(ERIN, &session_id(6), false);
    let refused = |answer: Result<InteractionProps, DbError>| match answer {
        Err(DbError::BadData(message)) => Ok(message),
        other => Err(format!("not refused as Node refuses it: {other:?}")),
    };

    for project in [NO_PLAN_PROJECT, UNKNOWN_PLAN_PROJECT] {
        let node = plan_refusal(&answers, project)?;
        let answer = authenticate_request(&resolver, &request_in(project, Some(&alice))?).await;
        assert_eq!(refused(answer)?, node, "{project}");
    }
    for project in [NO_PLAN_PROJECT, UNKNOWN_PLAN_PROJECT, ACME, FREE_PROJECT] {
        for token in [Some(erin.as_str()), None] {
            let props = authenticate_request(&resolver, &request_in(project, token)?).await?;
            assert_eq!(props.tenant_id.as_deref(), Some(project));
            assert_eq!(
                (props.current_plan, props.is_subscription_unpaid),
                (None, false),
                "{project} {token:?}"
            );
        }
    }

    // A server admin is held to no plan; a project on one is let in with it; and a request in
    // no project is held to none.
    let admin = session_for(ADMIN, &session_id(4), true);
    let props =
        authenticate_request(&resolver, &request_in(NO_PLAN_PROJECT, Some(&admin))?).await?;
    assert!(props.is_master_admin && props.current_plan.is_none());
    let props = authenticate_request(&resolver, &request_in(ACME, Some(&alice))?).await?;
    assert_eq!(props.current_plan, Some(ou_db_pg::PlanType::Growth));
    let mut nowhere = AuthRequestInput::default();
    nowhere.headers.insert(
        http::header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {alice}"))?,
    );
    assert!(authenticate_request(&resolver, &nowhere)
        .await?
        .tenant_id
        .is_none());

    // The project chooses a plan: let in at once. Its plan is kept from then on.
    run(
        &pool,
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'plan_free_monthly' WHERE "_id" = 'b0000000-0000-4000-8000-000000000004'"#,
    )
    .await?;
    let props =
        authenticate_request(&resolver, &request_in(NO_PLAN_PROJECT, Some(&alice))?).await?;
    assert_eq!(props.current_plan, Some(ou_db_pg::PlanType::Free));
    run(
        &pool,
        r#"UPDATE "Project" SET "paymentProviderPlanId" = NULL WHERE "_id" = 'b0000000-0000-4000-8000-000000000004'"#,
    )
    .await?;
    assert!(
        authenticate_request(&resolver, &request_in(NO_PLAN_PROJECT, Some(&alice))?)
            .await
            .is_ok(),
        "kept"
    );

    // A plan changed on this server is read again at once (`forgetCurrentPlan`): the next
    // request is held to the new plan, here refused as the project has none.
    resolver.forget_current_plan(NO_PLAN_PROJECT).await;
    let node = plan_refusal(&answers, NO_PLAN_PROJECT)?;
    let answer = authenticate_request(&resolver, &request_in(NO_PLAN_PROJECT, Some(&alice))?).await;
    assert_eq!(refused(answer)?, node);
    run(
        &pool,
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'plan_scale_monthly' WHERE "_id" = 'b0000000-0000-4000-8000-000000000001'"#,
    )
    .await?;
    resolver.forget_current_plan(&ACME.to_uppercase()).await;
    let props = authenticate_request(&resolver, &request_in(ACME, Some(&alice))?).await?;
    assert_eq!(props.current_plan, Some(ou_db_pg::PlanType::Scale));

    // Billing off: no plan is read, and none refuses.
    let billing_off = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            billing_enabled: false,
            ..settings()
        },
        SECRET.to_string(),
    )
    .with_clock(FixedClock::at(NOW_MS));
    let props = authenticate_request(
        &billing_off,
        &request_in(UNKNOWN_PLAN_PROJECT, Some(&alice))?,
    )
    .await?;
    assert!(props.current_plan.is_none());
    Ok(())
}

/// A pool on `pool`'s database that counts the statements sent through it: each takes a
/// connection, opened for it or idle.
fn counting(pool: &PgPool) -> (PgPool, Arc<AtomicUsize>) {
    let sent = Arc::new(AtomicUsize::new(0));
    let (opened, reused) = (sent.clone(), sent.clone());
    let counted = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(move |_, _| {
            opened.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        })
        .before_acquire(move |_, _| {
            reused.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect_lazy_with((*pool.connect_options()).clone());
    (counted, sent)
}

/// The server a channel's first message came from.
fn origin_of(published: &Published) -> Result<String, Box<dyn Error>> {
    let messages = published.messages()?;
    let first: Value = serde_json::from_str(messages.first().ok_or("nothing announced")?)?;
    Ok(text(&first, "origin")?.to_string())
}

/// What Node announces once it has built Alice's sets again in all her projects
/// (`RealtimeAccessChanges.announce({kind: PermissionsChanged, userId})`).
const ALICE_EVERYWHERE: &str = r#"{"origin":"{{origin}}","change":{"kind":"PermissionsChanged","userId":"a0000000-0000-4000-8000-000000000001"}}"#;

/// A sign-in builds a person's sets again in every project they are in, as Node's
/// `AccessTokenService.refreshUserAllPermissions` does: two reads for Alice's four projects,
/// her memberships and her teams' permission rows; each set what Node keeps for her there
/// (`valkeyAfterPermissions`, the per-project path's, which Node's `AccessTokenSignInReads`
/// pins the sign-in's to), a row one of her teams is given in another of her projects counted
/// in neither; then one announcement, with Valkey or without.
#[tokio::test]
async fn a_sign_in_builds_every_set_in_two_reads_and_announces_once_as_node_does() -> TestResult {
    let answers = answers()?;
    let written = answers["valkeyAfterPermissions"]
        .as_object()
        .ok_or("what Node wrote")?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    // Engineers (Alice's team in Acme) given a permission in the project she is in on another.
    run(
        &pool,
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
        VALUES ('f0000000-0000-4000-8000-0000000000ab', 1, 'b0000000-0000-4000-8000-000000000002', 'd0000000-0000-4000-8000-000000000001', 'ProjectOwner', false, 'All')"#,
    )
    .await?;
    let (counted, sent) = counting(&pool);
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    let published = Arc::new(Published::default());
    let resolver = PgAuthResolver::with_signing_key(counted, settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(valkey.clone())
        .with_announcements(published.clone());
    let refresher: &dyn PermissionRefresher = &resolver;
    refresher.refresh_all_permissions(ALICE).await?;
    assert_eq!(sent.load(Ordering::SeqCst), 2);
    let alices: Vec<&String> = written.keys().filter(|key| key.contains(ALICE)).collect();
    assert_eq!(alices.len(), 5);
    for key in alices {
        let node: Value = serde_json::from_str(text(&written[key], "value")?)?;
        let ours = valkey.get(key).await?.ok_or("nothing written")?;
        assert_eq!(kept_json(Some(&ours))?, sorted_labels(node), "{key}");
    }
    let origin = origin_of(&published)?;
    assert_eq!(
        published_since(&published, &origin, 0)?,
        vec![ALICE_EVERYWHERE.to_string()]
    );
    let without_valkey = PgAuthResolver::with_signing_key(pool, settings(), SECRET.to_string())
        .with_announcements(published.clone());
    without_valkey.refresh_all_permissions(ALICE).await?;
    assert_eq!(published.messages()?.len(), 2);
    Ok(())
}

/// A membership that names no team is no team of the person's, as `getTeamIdsForUser` reads it
/// (#14066: Node's `refreshUserTenantAccessPermission` failed on one, and so did the request):
/// in a project where they are on teams it changes nothing, and in one where it is all they
/// have, they hold no permissions there and are on no team.
#[tokio::test]
async fn a_membership_that_names_no_team_is_passed_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    let in_acme = permission_names(resolver.get_user_tenant_permissions(ALICE, ACME).await?);
    assert!(!in_acme.is_empty());
    let teams_in_acme = resolver.get_user_team_ids(ALICE, ACME).await?;
    run(
        &pool,
        r#"INSERT INTO "TeamMember" ("_id", "createdAt", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES ('e0000000-0000-4000-8000-0000000000ab', '2026-11-30T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', NULL, 'a0000000-0000-4000-8000-000000000001', true),
            ('e0000000-0000-4000-8000-0000000000ac', '2026-11-30T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000005', NULL, 'a0000000-0000-4000-8000-000000000001', true)"#,
    )
    .await?;

    // Read again by a server that keeps nothing of before.
    let resolver = resolver_on(&pool, FixedClock::at(NOW_MS));
    let read = resolver.get_user_tenant_permissions(ALICE, ACME).await?;
    assert_eq!(permission_names(read), in_acme);
    assert_eq!(
        resolver.get_user_team_ids(ALICE, ACME).await?,
        teams_in_acme
    );
    assert!(resolver
        .get_user_tenant_permissions(ALICE, FREE_PROJECT)
        .await?
        .is_none());
    assert!(resolver
        .get_user_team_ids(ALICE, FREE_PROJECT)
        .await?
        .is_empty());
    // As a job reads what she may do there.
    let props =
        ou_base_api::pg_auth::props_of_person_in_project(&pool, ALICE, FREE_PROJECT).await?;
    assert!(props.user_tenant_access_permission.is_empty());
    let props = ou_base_api::pg_auth::props_of_person_in_project(&pool, ALICE, ACME).await?;
    let in_acme_for_a_job = props.user_tenant_access_permission.get(ACME).cloned();
    assert_eq!(permission_names(in_acme_for_a_job), in_acme);
    Ok(())
}

/// A project someone is in on no team holds no set: what was kept of it is dropped, and their
/// global set still lists it. A project they have left keeps what is kept of it, for the
/// reads to refuse (Node's `refreshUserAllPermissions`).
#[tokio::test]
async fn a_project_on_no_team_keeps_no_set_and_one_left_keeps_its_own() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    run(
        &pool,
        r#"INSERT INTO "TeamMember" ("_id", "createdAt", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES ('e0000000-0000-4000-8000-0000000000aa', '2026-03-20T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000005', NULL, 'a0000000-0000-4000-8000-000000000001', true)"#,
    )
    .await?;
    let left = "b0000000-0000-4000-8000-000000000004";
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    for project_id in [FREE_PROJECT, left] {
        let key = format!("project-permissions-{ALICE}:{project_id}");
        let kept = kept_tenant_set(project_id);
        valkey.set(&key, kept, Duration::from_secs(600)).await?;
    }
    let (counted, sent) = counting(&pool);
    let resolver = PgAuthResolver::with_signing_key(counted, settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(valkey.clone());
    resolver.refresh_all_permissions(ALICE).await?;
    assert_eq!(sent.load(Ordering::SeqCst), 2);
    let no_team = format!("project-permissions-{ALICE}:{FREE_PROJECT}");
    assert_eq!(valkey.get(&no_team).await?, None);
    let left_key = format!("project-permissions-{ALICE}:{left}");
    assert_eq!(valkey.get(&left_key).await?, Some(kept_tenant_set(left)));
    let mut node: Value = serde_json::from_str(text(
        &answers["valkeyAfterPermissions"][format!("user-{ALICE}")],
        "value",
    )?)?;
    node["projectIds"]
        .as_array_mut()
        .ok_or("her projects")?
        .insert(0, json!({ "_type": "ObjectID", "value": FREE_PROJECT }));
    let global = valkey
        .get(&format!("user-{ALICE}"))
        .await?
        .ok_or("her set")?;
    assert_eq!(kept_json(Some(&global))?, node);
    Ok(())
}

/// Someone only invited, never in a project: their global set lists none, and no permission
/// row is read (Node's `refreshUserAllPermissions`).
#[tokio::test]
async fn someone_in_no_project_lists_none_and_no_permission_row_is_read() -> TestResult {
    let answers = answers()?;
    let invited = "a0000000-0000-4000-8000-000000000005";
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let (counted, sent) = counting(&pool);
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    let resolver = PgAuthResolver::with_signing_key(counted, settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(valkey.clone());
    resolver.refresh_all_permissions(invited).await?;
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    let key = format!("user-{invited}");
    let node: Value =
        serde_json::from_str(text(&answers["valkeyAfterPermissions"][&key], "value")?)?;
    let ours = valkey.get(&key).await?.ok_or("their set")?;
    assert_eq!(kept_json(Some(&ours))?, node);
    Ok(())
}

/// A Valkey that answers no write of a set until `writes` have come, keeping the order they came
/// in, and refuses the one to `refused`. The marks the sets count under are written before them.
struct AnswersOnceAllCame {
    came: std::sync::Mutex<Vec<String>>,
    all_came: tokio::sync::Barrier,
    refused: Option<String>,
}

impl AnswersOnceAllCame {
    fn new(writes: usize, refused: Option<String>) -> Self {
        Self {
            came: std::sync::Mutex::new(Vec::new()),
            all_came: tokio::sync::Barrier::new(writes),
            refused,
        }
    }

    async fn write(&self, key: &str) -> Result<(), CacheError> {
        if key.starts_with(PERMISSION_MARK_KEYS_START) {
            return Ok(());
        }
        self.came
            .lock()
            .map_err(|error| CacheError::Backend(error.to_string()))?
            .push(key.to_string());
        self.all_came.wait().await;
        match &self.refused {
            Some(refused) if refused == key => Err(CacheError::Backend("refused".to_string())),
            _ => Ok(()),
        }
    }
}

#[async_trait]
impl CacheBackend for AnswersOnceAllCame {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }

    async fn set(&self, key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        self.write(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.write(key).await
    }
}

/// The sets a sign-in builds are all sent before any is answered: the global set first, then
/// each project's in the order it lists them; and one Valkey refuses fails the sign-in, with
/// nothing announced (Node's `refreshUserAllPermissions`).
#[tokio::test]
async fn the_sets_are_sent_at_once_and_one_refused_announces_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let in_order = [
        format!("user-{ALICE}"),
        format!("project-permissions-{ALICE}:b0000000-0000-4000-8000-000000000006"),
        format!("project-permissions-{ALICE}:b0000000-0000-4000-8000-000000000002"),
        format!("project-permissions-{ALICE}:b0000000-0000-4000-8000-000000000003"),
        format!("project-permissions-{ALICE}:{ACME}"),
    ];
    for refused in [None, Some(in_order[2].clone())] {
        let valkey = Arc::new(AnswersOnceAllCame::new(in_order.len(), refused.clone()));
        let published = Arc::new(Published::default());
        let resolver =
            PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
                .with_clock(FixedClock::at(NOW_MS))
                .with_shared_cache(valkey.clone())
                .with_announcements(published.clone());
        let built = tokio::time::timeout(
            Duration::from_secs(10),
            resolver.refresh_all_permissions(ALICE),
        )
        .await?;
        assert_eq!(
            *valkey.came.lock().map_err(|error| error.to_string())?,
            in_order
        );
        if refused.is_some() {
            assert!(matches!(built, Err(DbError::Database(_))), "{built:?}");
            assert_eq!(published.messages()?, Vec::<String>::new());
        } else {
            built?;
            assert_eq!(published.messages()?.len(), 1);
        }
    }
    Ok(())
}

/// What the models' hooks hold to build or drop permission sets - the resolver, behind the
/// relay they are given - announces what the resolver announces for the same writes
/// (`permissionWrites`: `TeamMemberService.refreshTokens`, then
/// `AccessTokenService.invalidateUserTenantAccessPermissions`).
#[tokio::test]
async fn the_refresher_the_hooks_hold_announces_what_node_announces() -> TestResult {
    let answers = answers()?;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let published = Arc::new(Published::default());
    let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(Arc::new(LocalCacheBackend::new(10_000)))
        .with_announcements(published.clone());
    let relay = PermissionRefreshRelay::new();
    assert!(relay.relay_to(Arc::new(resolver)));
    relay.refresh_permissions_in_project(ALICE, ACME).await?;
    relay
        .forget_permissions_in_projects(&[(ADMIN, ACME), (BOB, ACME), (ADMIN, FREE_PROJECT)])
        .await;
    let mut node = node_published(node_write(&answers, "Alice leaves Contractors")?)?;
    node.extend(node_published(node_write(
        &answers,
        "Engineers are given a permission",
    )?)?);
    let origin = origin_of(&published)?;
    assert_eq!(published_since(&published, &origin, 0)?, node);
    Ok(())
}
