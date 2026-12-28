//! Token signing keys, password verification under a rotated secret, purpose
//! bound JWTs and the session cookies, as `crypto_tokens` offers them.

use chrono::{Duration, TimeZone, Utc};
use ou_auth::crypto_tokens::{
    build_user_session_cookies, cookie_names, DashboardPrivateUserSessionClaims, DecodeOptions,
    FormPrivateUserSessionClaims, JsonWebToken, JsonWebTokenPurpose, PasswordHash, TokenSigningKey,
    UserSessionCookieInput, INVALID_TOKEN_MESSAGE,
};
use ou_auth::{AuthError, HttpProtocol};
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DASHBOARD: &str = "1f6b0c2d-3e4a-4b5c-8d6e-7f8091a2b3c4";
const FORM: &str = "2a7c1d3e-4f5b-4c6d-9e7f-8091a2b3c4d5";
const USER: &str = "3b8d2e4f-5a6c-4d7e-af80-91a2b3c4d5e6";
const SESSION: &str = "4c9e3f5a-6b7d-4e8f-b091-a2b3c4d5e6f7";

#[test]
fn an_installation_key_is_used_only_when_well_formed() -> TestResult {
    let mut key =
        TokenSigningKey::from_encryption_secret(Some("please-change-this-to-random-value"));
    assert!(!key.is_encryption_secret_used());
    let refused = key.use_installation_key("not-hex");
    assert!(matches!(refused, Err(AuthError::BadData(_))));
    assert!(!key.is_installation_key_loaded());

    let installation = "ab".repeat(32);
    key.use_installation_key(installation.as_str())?;
    assert!(key.is_installation_key_loaded());
    assert_eq!(key.active_key(), installation);
    assert_eq!(
        key.derive_key("label"),
        TokenSigningKey::from_encryption_secret(Some(&installation)).derive_key("label")
    );
    Ok(())
}

#[test]
fn a_password_hashed_under_the_previous_secret_still_matches() -> TestResult {
    let salt = PasswordHash::generate_salt();
    let under_previous = PasswordHash::hash("Pass-1", &salt, "previous-secret")?;
    let under_current = PasswordHash::hash("Pass-1", &salt, "current-secret")?;

    let current = PasswordHash::verify_with_rotation(
        "Pass-1",
        &under_current,
        Some(&salt),
        "current-secret",
        Some("previous-secret"),
    )?;
    assert!(current.matched && !current.matched_previous_secret && !current.needs_upgrade);

    let previous = PasswordHash::verify_with_rotation(
        "Pass-1",
        &under_previous,
        Some(&salt),
        "current-secret",
        Some("previous-secret"),
    )?;
    assert!(previous.matched && previous.matched_previous_secret && previous.needs_upgrade);

    for prior in [
        Some("previous-secret"),
        Some(""),
        Some("current-secret"),
        None,
    ] {
        let wrong = PasswordHash::verify_with_rotation(
            "Wrong-1",
            &under_previous,
            Some(&salt),
            "current-secret",
            prior,
        )?;
        assert!(!wrong.matched && !wrong.needs_upgrade, "{prior:?}");
    }

    // The time a password check takes, spent for an address with no account.
    PasswordHash::spend_verification_time("", "current-secret", Some("previous-secret"))?;
    PasswordHash::spend_verification_time("Pass-1", "current-secret", None)?;
    PasswordHash::spend_verification_time("Pass-1", "current-secret", Some("previous-secret"))?;
    PasswordHash::spend_verification_time("Pass-1", "current-secret", Some("current-secret"))?;
    Ok(())
}

#[test]
fn every_purpose_has_its_wire_name() {
    use JsonWebTokenPurpose as P;
    let names = [
        (P::UserSession, "user-session"),
        (P::UserSessionSignOut, "user-session-sign-out"),
        (P::SsoSignIn, "sso-sign-in"),
        (P::StatusPageSession, "status-page-session"),
        (P::StatusPageSessionSignOut, "status-page-session-sign-out"),
        (
            P::DashboardPrivateUserSession,
            "dashboard-private-user-session",
        ),
        (
            P::DashboardPrivateUserSessionSignOut,
            "dashboard-private-user-session-sign-out",
        ),
        (P::FormPrivateUserSession, "form-private-user-session"),
        (
            P::FormPrivateUserSessionSignOut,
            "form-private-user-session-sign-out",
        ),
        (P::Reseller, "reseller"),
        (P::ProjectSsoConfirmation, "project-sso-confirmation"),
    ];
    for (purpose, name) in names {
        assert_eq!(purpose.as_str(), name);
        assert_eq!(serde_json::to_value(purpose).ok(), Some(json!(name)));
    }
}

fn lifetime(key: &TokenSigningKey, token: &str, purpose: JsonWebTokenPurpose) -> Option<i64> {
    let decoded =
        JsonWebToken::verify_for_purpose(key, token, purpose, DecodeOptions::default()).ok()?;
    Some(decoded.expires_at_ms? - decoded.issued_at_ms?)
}

/// Node's `signDashboardPrivateUserSessionToken` and its sign-out twin (and
/// the form's): a session lasts what it asks for, 15 minutes at most and by
/// default; a sign-out cookie as long as asked, and no other purpose is
/// signed by them.
#[test]
fn private_user_tokens_last_as_node_signs_them() -> TestResult {
    use JsonWebTokenPurpose as P;
    let key = TokenSigningKey::from_encryption_secret(Some("f5-token-secret-0123456789abcdef"));
    let dashboard = DashboardPrivateUserSessionClaims {
        dashboard_id: DASHBOARD.to_string(),
        user_id: USER.to_string(),
        session_id: SESSION.to_string(),
    };
    let form = FormPrivateUserSessionClaims {
        form_id: FORM.to_string(),
        user_id: USER.to_string(),
        session_id: SESSION.to_string(),
    };
    let sign_dashboard = |purpose, ttl| {
        JsonWebToken::sign_dashboard_private_user_token(&key, &dashboard, purpose, ttl, None)
    };
    let sign_form =
        |purpose, ttl| JsonWebToken::sign_form_private_user_token(&key, &form, purpose, ttl, None);

    for (session, sign_out, sign) in [
        (
            P::DashboardPrivateUserSession,
            P::DashboardPrivateUserSessionSignOut,
            &sign_dashboard as &dyn Fn(P, i64) -> Result<String, AuthError>,
        ),
        (
            P::FormPrivateUserSession,
            P::FormPrivateUserSessionSignOut,
            &sign_form,
        ),
    ] {
        assert_eq!(lifetime(&key, &sign(session, 300)?, session), Some(300_000));
        assert_eq!(
            lifetime(&key, &sign(session, 7_200)?, session),
            Some(900_000)
        );
        assert_eq!(lifetime(&key, &sign(session, 0)?, session), Some(900_000));
        assert_eq!(
            lifetime(&key, &sign(sign_out, 7_200)?, sign_out),
            Some(7_200_000)
        );
        assert!(matches!(
            sign(P::UserSession, 60),
            Err(AuthError::BadData(_))
        ));
    }
    Ok(())
}

fn signed(key: &TokenSigningKey, claims: Value) -> Result<String, AuthError> {
    let map = match claims {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    JsonWebToken::sign_json_payload(key, map, 600, Some(at(0)))
}

fn at(seconds: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000, 0)
        .single()
        .unwrap_or_default()
        + Duration::seconds(seconds)
}

/// `jwt.verify`: a token is good from its `nbf` until its `exp`, and
/// `acceptExpired` takes an expired one (logout ending its own session).
#[test]
fn a_payload_is_good_between_nbf_and_exp() -> TestResult {
    let key = TokenSigningKey::from_encryption_secret(Some("f5-token-secret-0123456789abcdef"));
    let at_time = |seconds, accept_expired| DecodeOptions {
        accept_expired,
        now: Some(at(seconds)),
    };
    let not_before = signed(&key, json!({ "nbf": at(60).timestamp() }))?;
    assert!(JsonWebToken::decode_json_payload(&key, &not_before, at_time(30, false)).is_err());
    assert!(JsonWebToken::decode_json_payload(&key, &not_before, at_time(90, false)).is_ok());
    // Signed at 0 for 600 seconds.
    assert!(JsonWebToken::decode_json_payload(&key, &not_before, at_time(600, false)).is_err());
    let expired = JsonWebToken::decode_json_payload(&key, &not_before, at_time(900, true))?;
    assert_eq!(expired["exp"], json!(at(600).timestamp()));

    let mut timeless = Map::new();
    timeless.insert("data".to_string(), json!("x"));
    let no_times =
        ou_auth::crypto_tokens::JsonWebToken::sign_json_payload(&key, timeless, 0, None)?;
    assert!(JsonWebToken::decode_json_payload(&key, &no_times, at_time(-10, false)).is_ok());
    Ok(())
}

/// Whether a token whose only claim is `claim`, signed as this server
/// signs, is taken at `at(0)`; a refusal is the invalid token's.
fn is_taken(
    key: &TokenSigningKey,
    claim: &str,
    value: &Value,
    accept_expired: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut claims = Map::new();
    claims.insert(claim.to_string(), value.clone());
    let token = ou_crypto::sign_hs256_jwt(&claims, key.active_key())?;
    let options = DecodeOptions {
        accept_expired,
        now: Some(at(0)),
    };
    match JsonWebToken::decode_json_payload(key, &token, options) {
        Ok(_) => Ok(true),
        Err(AuthError::BadData(message)) if message == INVALID_TOKEN_MESSAGE => Ok(false),
        Err(other) => Err(other.into()),
    }
}

/// `jwt.verify` (#13990): an `nbf` or `exp` that is there but is not a
/// number refuses the token, whatever else it is ("invalid nbf value",
/// "invalid exp value"), and one that is a number is compared as one,
/// fraction and all, with the whole seconds of now. Taking an expired token
/// (`ignoreExpiration`), it reads no `exp` at all.
#[test]
fn a_time_claim_is_read_as_jsonwebtoken_reads_it() -> TestResult {
    let key = TokenSigningKey::from_encryption_secret(Some("f5-token-secret-0123456789abcdef"));
    let now = at(0).timestamp();
    let not_numbers = [
        Value::Null,
        json!(true),
        json!(false),
        json!(""),
        json!(now.to_string()),
        json!([]),
        json!([now]),
        json!({}),
        json!({ "seconds": now }),
    ];
    for value in &not_numbers {
        for claim in ["nbf", "exp"] {
            assert!(!is_taken(&key, claim, value, false)?, "{claim}: {value}");
        }
        assert!(!is_taken(&key, "nbf", value, true)?, "nbf: {value}");
        assert!(is_taken(&key, "exp", value, true)?, "exp: {value}");
    }

    let now = now as f64;
    for (claim, value, taken) in [
        ("nbf", json!(now + 0.5), false),
        ("nbf", json!(now), true),
        ("nbf", json!(now - 0.5), true),
        ("nbf", json!(-1), true),
        ("exp", json!(now + 0.5), true),
        ("exp", json!(now), false),
        ("exp", json!(now - 0.5), false),
        ("exp", json!(1e21), true),
    ] {
        assert_eq!(
            is_taken(&key, claim, &value, false)?,
            taken,
            "{claim}: {value}"
        );
    }
    Ok(())
}

/// A token signed as this server signs, holding `claims`.
fn signed_with(key: &TokenSigningKey, claims: Value) -> Result<String, Box<dyn std::error::Error>> {
    let claims = match claims {
        Value::Object(claims) => claims,
        _ => Map::new(),
    };
    Ok(ou_crypto::sign_hs256_jwt(&claims, key.active_key())?)
}

/// When a token was issued and when it expires, as Node's `decode` reads
/// them (`issuedAtMs`, `getExpiresAtMs`): any number, fraction and all, in
/// ms - here in whole ms, rounded up. An access token an earlier release signed (no purpose) is one signed
/// to last fifteen minutes or less, its `exp` less its `iat` - whichever
/// comes first. What each is read as is what Node's code read.
#[test]
fn a_tokens_times_are_read_as_node_reads_them() -> TestResult {
    let key = TokenSigningKey::from_encryption_secret(Some("f5-token-secret-0123456789abcdef"));
    let now = at(0).timestamp() as f64;
    let options = DecodeOptions {
        accept_expired: false,
        now: Some(at(0)),
    };
    let session = |purpose: Option<&str>, iat: f64, exp: f64| {
        let mut claims = json!({ "userId": USER, "sessionId": SESSION, "iat": iat, "exp": exp });
        if let Some(purpose) = purpose {
            claims["purpose"] = json!(purpose);
        }
        signed_with(&key, claims)
    };
    let read = |token: &str| {
        JsonWebToken::verify_for_purpose(&key, token, JsonWebTokenPurpose::UserSession, options)
            .map(|decoded| (decoded.issued_at_ms, decoded.expires_at_ms))
    };

    let token = session(Some("user-session"), now - 10.25, now + 600.75)?;
    let times = (Some(1_699_999_989_750), Some(1_700_000_600_750));
    assert_eq!(read(&token)?, times);
    // Node's 1699999989749.5999 and 1700000600000.0999 ms, rounded up.
    let token = session(Some("user-session"), now - 10.2504, now + 600.0001)?;
    let times = (Some(1_699_999_989_750), Some(1_700_000_600_001));
    assert_eq!(read(&token)?, times);

    // An earlier release's, signed for fifteen minutes to the fraction.
    let token = session(None, now - 10.25, now - 10.25 + 900.0)?;
    let times = (Some(1_699_999_989_750), Some(1_700_000_889_750));
    assert_eq!(read(&token)?, times);
    let token = session(None, now - 10.25, now - 10.25 + 900.5)?;
    assert!(read(&token).is_err());
    // Its `exp` before its `iat`: signed for less than no time at all.
    let token = session(None, now + 1000.0, now + 500.0)?;
    let times = (Some(1_700_001_000_000), Some(1_700_000_500_000));
    assert_eq!(read(&token)?, times);
    Ok(())
}

/// What `Boolean(value)` makes of a claim, for each JSON type.
#[test]
fn claims_name_things_when_javascript_finds_them_truthy() {
    let user_session = |extra: Value| {
        let mut claims = Map::new();
        claims.insert("purpose".to_string(), json!("user-session"));
        claims.insert("userId".to_string(), json!(USER));
        claims.insert("sessionId".to_string(), json!(SESSION));
        claims.insert("statusPageId".to_string(), extra);
        JsonWebToken::is_for(&claims, JsonWebTokenPurpose::UserSession)
    };
    for falsy in [json!(null), json!(false), json!(0), json!(0.0), json!("")] {
        assert!(user_session(falsy.clone()), "{falsy}");
    }
    for truthy in [json!(true), json!(-1), json!("x"), json!([]), json!({})] {
        assert!(!user_session(truthy.clone()), "{truthy}");
    }
}

#[test]
fn session_cookies_carry_the_timezone_and_picture_when_there_are_some() {
    let cookies = |timezone, profile_pic_id| {
        build_user_session_cookies(&UserSessionCookieInput {
            user_id: USER,
            email: "a@example.com",
            name: "A",
            timezone,
            is_master_admin: true,
            profile_pic_id,
            access_token: "access",
            access_token_ttl_seconds: 900,
            refresh_token: "refresh",
            refresh_token_ttl_seconds: -5,
            sign_out_token: "sign-out",
            protocol: HttpProtocol::Https,
        })
        .into_iter()
        .map(|c| c.to_header_value())
        .collect::<Vec<_>>()
    };
    let with = cookies(Some("Europe/Berlin"), Some("pic-1"));
    // Kept thirty days, whatever is left of the session, as Node keeps it.
    assert!(with.iter().any(|c| c.starts_with(&format!(
        "{}=Europe%2FBerlin; Max-Age=2592000; Path=/;",
        cookie_names::USER_TIMEZONE
    ))));
    assert!(with
        .iter()
        .any(|c| c.starts_with(&format!("{}=pic-1;", cookie_names::USER_PROFILE_PIC_ID))));
    assert!(with
        .iter()
        .any(|c| c.starts_with(&format!("{}=true;", cookie_names::USER_IS_MASTER_ADMIN))));
    let without = cookies(Some(""), None);
    assert_eq!(without.len() + 2, with.len());
    assert!(!without
        .iter()
        .any(|c| c.starts_with(cookie_names::USER_TIMEZONE)));
}
