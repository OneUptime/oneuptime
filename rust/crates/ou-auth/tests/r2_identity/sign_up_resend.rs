//! A sign-up's email, sent again, as Node's `resendSignUpEmail` does
//! (#9816): the sign-up hands its "check your email" page a resend token
//! naming its attempt, never an account, and the attempt - kept in the
//! cache - says what the sign-up sent, which is what is sent again. The
//! token and the attempt's record are the ones Node's own code writes.

use crate::common::{user, App, TestResult, HOST, SECRET};
use crate::verification_link::open;
use async_trait::async_trait;
use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use ou_auth::account_mail::{AccountMailError, AccountMailKind};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::oidc::is_valid_email;
use ou_auth::passkeys::{ChallengeStore, FailingChallengeStore, InMemoryChallengeStore};
use ou_auth::router::IdentityStore;
use ou_auth::sign_up_attempt::{self, SignUpAttemptKind, SignUpAttemptRecord};
use ou_auth::verification_resend::{
    generate_sign_up_resend_token, verify_resend_token, verify_sign_up_resend_token,
    SignUpResendTokenClaims, SIGN_UP_RESEND_TOKEN_KEY_LABEL,
};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::Arc;
use uuid::Uuid;

const RESEND: &str = "/api/identity/resend-verification-email";
const INVALID: &str = "This verification request is no longer valid. Sign in with your email and password and we will send you a new verification link.";

/// The `ENCRYPTION_SECRET` Node signed [`NODE_TOKEN`] with.
const NODE_SECRET: &str = concat!("probe-", "signing-secret-for-resend-tests");
/// The attempt Node's token names.
const NODE_ATTEMPT: &str = "node-made-this-sign-up-attempt-for-ada-0001";
/// What Node's `VerificationEmailResendToken.generateForSignUp` gave for
/// `Ada@Example.com` and [`NODE_ATTEMPT`] at 2026-12-13T09:43:00Z.
const NODE_TOKEN: &str = concat!(
    "v2.eyJ2IjoyLCJlIjoiYWRhQGV4YW1wbGUuY29tIiwibiI6Im5vZGUtbWFkZS10aGlzLXNpZ24tdXAtYXR0ZW1wdC1mb3ItYWRhLTAwMDEiLCJpIjoxNzk3MTU0OTgwMDAwLCJ4IjoxNzk3MjQxMzgwMDAwfQ",
    ".7DXiiwi-nN0UzqTzw0KxQHaxld3Ad_5eeW9PQw3nkMo"
);
const NODE_ISSUED_AT: &str = "2026-12-13T09:43:00Z";
/// The account Node's attempt records were written for.
const ADA: &str = "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d2e";

type BoxResult<T> = Result<T, Box<dyn std::error::Error>>;

/// The password the sign-ups here choose, made at run time.
fn password() -> String {
    ["Sign", "Up", "Password", "7"].join("-")
}

fn at(text: &str) -> BoxResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn node_key() -> TokenSigningKey {
    TokenSigningKey::from_encryption_secret(Some(NODE_SECRET))
}

/// A sign-up's token whose payload is `claims`, signed as Node signs one.
fn signed(key: &TokenSigningKey, claims: &str) -> BoxResult<String> {
    let payload = URL_SAFE_NO_PAD.encode(claims);
    Ok(format!("v2.{payload}.{}", signature(key, &payload)?))
}

fn signature(key: &TokenSigningKey, payload: &str) -> BoxResult<String> {
    let derived = key.derive_key(SIGN_UP_RESEND_TOKEN_KEY_LABEL);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&derived).map_err(|e| e.to_string())?;
    mac.update(format!("v2.{payload}").as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

#[test]
fn nodes_sign_up_token_is_written_and_read_as_node_does() -> TestResult {
    let key = node_key();
    let issued = at(NODE_ISSUED_AT)?;
    let token = generate_sign_up_resend_token(&key, "Ada@Example.com", NODE_ATTEMPT, issued);
    assert_eq!(token, NODE_TOKEN);
    let claims = SignUpResendTokenClaims {
        email: "ada@example.com".to_string(),
        issued_at: issued,
        attempt_id: NODE_ATTEMPT.to_string(),
    };
    assert_eq!(
        verify_sign_up_resend_token(&key, NODE_TOKEN, issued),
        Some(claims.clone())
    );
    // Up to five minutes of another clock running ahead is allowed.
    let early = issued - Duration::minutes(5);
    assert_eq!(
        verify_sign_up_resend_token(&key, NODE_TOKEN, early),
        Some(claims)
    );
    let earlier = early - Duration::milliseconds(1);
    assert_eq!(verify_sign_up_resend_token(&key, NODE_TOKEN, earlier), None);
    // A day, then never again.
    let last = issued + Duration::days(1) - Duration::milliseconds(1);
    assert!(verify_sign_up_resend_token(&key, NODE_TOKEN, last).is_some());
    let expired = issued + Duration::days(1);
    assert_eq!(verify_sign_up_resend_token(&key, NODE_TOKEN, expired), None);
    // Another installation's key, or one changed character, is a forgery;
    // and neither kind of token is read as the other.
    let other = TokenSigningKey::from_encryption_secret(Some(SECRET));
    assert_eq!(
        verify_sign_up_resend_token(&other, NODE_TOKEN, issued),
        None
    );
    let forged = format!("{}w", &NODE_TOKEN[..NODE_TOKEN.len() - 1]);
    assert_eq!(verify_sign_up_resend_token(&key, &forged, issued), None);
    assert_eq!(verify_resend_token(&key, NODE_TOKEN, issued), None);
    Ok(())
}

/// What Node's `verifySignUp` gave for these claims at
/// 2026-12-13T09:43:00Z, each signed with its key.
#[test]
fn a_sign_up_token_is_read_only_in_nodes_shape() -> TestResult {
    let key = node_key();
    let now = at(NODE_ISSUED_AT)?;
    let good = format!(
        r#"{{"v":2,"e":"ada@example.com","n":"{NODE_ATTEMPT}","i":1797154980000,"x":1797241380000}}"#
    );
    let read = |claims: &str| -> BoxResult<Option<(String, i64)>> {
        let claims = verify_sign_up_resend_token(&key, &signed(&key, claims)?, now);
        Ok(claims.map(|claims| (claims.email, claims.issued_at.timestamp_millis())))
    };
    let ada = |issued_ms: i64| Some(("ada@example.com".to_string(), issued_ms));
    let accepted = [
        (good.clone(), ada(1797154980000)),
        (
            good.replace("ada@example", "Ada@Example"),
            ada(1797154980000),
        ),
        (
            good.replace("1797154980000", "1797155280000"),
            ada(1797155280000),
        ),
        (
            good.replace("1797241380000", "1797154980001"),
            ada(1797154980000),
        ),
        (
            good.replace("1797241380000", "9007199254740991"),
            ada(1797154980000),
        ),
        (good.replace(r#""v":2"#, r#""v":2.0"#), ada(1797154980000)),
        (
            good.replace("1797154980000", "1797154980000.0")
                .replace("1797241380000", "1.797241380000e12"),
            ada(1797154980000),
        ),
        (good.replace("1797154980000", "-0"), ada(0)),
    ];
    for (claims, expected) in &accepted {
        assert_eq!(read(claims)?, *expected, "{claims}");
    }
    let refused = [
        "not json".to_string(),
        "[1]".to_string(),
        "null".to_string(),
        good.replace(r#""v":2"#, r#""v":1"#),
        good.replace(r#""v":2"#, r#""v":"2""#),
        good.replace(r#""ada@example.com""#, r#""not-an-address""#),
        good.replace(r#""ada@example.com""#, "5"),
        good.replace(r#""ada@example.com""#, r#"" ada@example.com""#),
        good.replace(NODE_ATTEMPT, &NODE_ATTEMPT[1..]),
        good.replace(NODE_ATTEMPT, &format!("{NODE_ATTEMPT}1")),
        good.replace(NODE_ATTEMPT, &format!("+{}", &NODE_ATTEMPT[1..])),
        good.replace(&format!(r#""n":"{NODE_ATTEMPT}","#), ""),
        good.replace("1797154980000", "1797154980000.5"),
        good.replace("1797154980000", "9007199254740992"),
        good.replace(r#","x":1797241380000"#, ""),
        good.replace(r#""i":1797154980000"#, r#""i":"1797154980000""#),
        good.replace("1797154980000", "1797155280001"),
        good.replace("1797241380000", "1797154980000"),
    ];
    for claims in &refused {
        assert_eq!(read(claims)?, None, "{claims}");
    }
    let body = NODE_TOKEN.trim_start_matches("v2.");
    let (payload, sig) = body.split_once('.').ok_or("no signature")?;
    let shapes = [
        format!("v1.{body}"),
        format!("v2.{payload}+.{sig}"),
        format!("v2.{payload}.{}", &sig[1..]),
        format!("v2..{sig}"),
        format!("v2.{payload}"),
        format!(
            "v2.{}.{}",
            "A".repeat(901),
            signature(&key, &"A".repeat(901))?
        ),
        format!("v2.A.{}", signature(&key, "A")?),
        format!("{NODE_TOKEN}.x"),
    ];
    for shape in &shapes {
        assert_eq!(
            verify_sign_up_resend_token(&key, shape, now),
            None,
            "{shape}"
        );
    }
    // An attempt id of another length or alphabet - one Node never mints -
    // is not read.
    for attempt in [
        &NODE_ATTEMPT[1..],
        &format!("{NODE_ATTEMPT}1"),
        &format!("!{}", &NODE_ATTEMPT[1..]),
    ] {
        let token = generate_sign_up_resend_token(&key, "ada@example.com", attempt, now);
        assert_eq!(
            verify_sign_up_resend_token(&key, &token, now),
            None,
            "{attempt}"
        );
    }
    // Every address a sign-up takes has a token that is read: the longest an
    // account's may be, written at its longest in JSON, fits.
    let longest = format!("\"{}\"@a.b", "\u{1}".repeat(94));
    assert!(is_valid_email(&longest) && longest.len() == 100);
    let long = format!("{}@example.com", "a".repeat(239));
    for email in [longest, long] {
        let token = generate_sign_up_resend_token(&key, &email, NODE_ATTEMPT, now);
        let claims = verify_sign_up_resend_token(&key, &token, now);
        assert_eq!(claims.map(|claims| claims.email), Some(email));
    }
    Ok(())
}

/// A challenge store that remembers how long each value was kept for.
#[derive(Debug, Default)]
struct Recorder {
    kept: InMemoryChallengeStore,
    sets: Mutex<Vec<(String, String, std::time::Duration)>>,
}

#[async_trait]
impl ChallengeStore for Recorder {
    async fn set(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<(), AuthError> {
        self.sets.lock().push((key.to_string(), value.clone(), ttl));
        self.kept.set(key, value, ttl).await
    }

    async fn set_nx(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<bool, AuthError> {
        self.kept.set_nx(key, value, ttl).await
    }

    async fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
        self.kept.get(key).await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, AuthError> {
        self.kept.take(key).await
    }

    async fn take_if_json_matches(
        &self,
        key: &str,
        expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError> {
        self.kept.take_if_json_matches(key, expected).await
    }

    async fn take_if_equals(&self, key: &str, expected: &str) -> Result<bool, AuthError> {
        self.kept.take_if_equals(key, expected).await
    }
}

/// What Node's `SignUpAttempt` wrote, and for how long, for an unclaimed
/// account's attempt and its resends.
#[tokio::test]
async fn an_attempt_is_kept_as_node_keeps_it() -> TestResult {
    let store = Recorder::default();
    let key = format!("identity-sign-up-attempt-{NODE_ATTEMPT}");
    let kind = SignUpAttemptKind::UnclaimedAccount;
    sign_up_attempt::record(&store, NODE_ATTEMPT, ADA, kind).await?;
    let day = std::time::Duration::from_secs(86_400);
    let written = format!(r#"{{"u":"{ADA}","k":"unclaimed-account","r":[]}}"#);
    assert_eq!(store.sets.lock().clone(), vec![(key.clone(), written, day)]);
    let record = sign_up_attempt::read(&store, NODE_ATTEMPT)
        .await?
        .ok_or("not kept")?;
    let resent = at("2026-12-13T09:45:00.250Z")?;
    let expires = at("2026-12-14T09:43:00Z")?;
    sign_up_attempt::note_resend(&store, NODE_ATTEMPT, &record, resent, expires).await?;
    let one_more = Duration::milliseconds(1);
    sign_up_attempt::note_resend(&store, NODE_ATTEMPT, &record, resent, resent + one_more).await?;
    // Nothing is kept once the token has stopped working.
    sign_up_attempt::note_resend(&store, NODE_ATTEMPT, &record, resent, resent).await?;
    let noted = format!(r#"{{"u":"{ADA}","k":"unclaimed-account","r":[1797155100250]}}"#);
    let seconds = std::time::Duration::from_secs;
    assert_eq!(
        store.sets.lock()[1..].to_vec(),
        vec![
            (key.clone(), noted.clone(), seconds(86_280)),
            (key, noted, seconds(1)),
        ]
    );
    // The last twenty resends are kept: far more than any cap allows.
    let many = SignUpAttemptRecord {
        resent_at: (0..20)
            .map(|n| DateTime::from_timestamp_millis(1797154980000 + n).ok_or("no instant"))
            .collect::<Result<_, _>>()?,
        ..record
    };
    sign_up_attempt::note_resend(&store, "twenty", &many, resent, expires).await?;
    let kept: Vec<String> = (1..20)
        .map(|n| (1797154980000_i64 + n).to_string())
        .chain(["1797155100250".to_string()])
        .collect();
    let twenty = format!(
        r#"{{"u":"{ADA}","k":"unclaimed-account","r":[{}]}}"#,
        kept.join(",")
    );
    let last = store.sets.lock().last().cloned().ok_or("not written")?;
    assert_eq!(
        last,
        (
            "identity-sign-up-attempt-twenty".to_string(),
            twenty,
            seconds(86_280)
        )
    );
    Ok(())
}

/// What Node's `SignUpAttempt.read` made of these records.
#[tokio::test]
async fn an_attempt_is_read_as_node_reads_it() -> TestResult {
    let store = InMemoryChallengeStore::new();
    let upper = ADA.to_uppercase();
    let record = |u: &str, kind, resent: &[i64]| -> BoxResult<_> {
        let resent_at = resent
            .iter()
            .map(|ms| DateTime::from_timestamp_millis(*ms).ok_or("no instant"))
            .collect::<Result<_, _>>()?;
        Ok(Some(SignUpAttemptRecord {
            user_id: u.to_string(),
            kind,
            resent_at,
        }))
    };
    let cases = [
        (
            format!(r#"{{"u":"{ADA}","k":"new-account","r":[]}}"#),
            record(ADA, SignUpAttemptKind::NewAccount, &[])?,
        ),
        (
            format!(
                r#"{{"u":"{ADA}","k":"existing-account","r":[1797154980000,"x",1.5,9007199254740992,1797154981000.0,null]}}"#
            ),
            record(
                ADA,
                SignUpAttemptKind::ExistingAccount,
                &[1797154980000, 1797154981000],
            )?,
        ),
        (
            format!(r#"{{"u":"{upper}","k":"unclaimed-account","r":[]}}"#),
            record(&upper, SignUpAttemptKind::UnclaimedAccount, &[])?,
        ),
        (format!(r#"{{"u":"{ADA}","k":"New-Account","r":[]}}"#), None),
        (
            r#"{"u":"6f1b8c2e4d3a4b5c9d8e7f6a5b4c3d2e","k":"new-account","r":[]}"#.to_string(),
            None,
        ),
        (
            format!(r#"{{"u":"{ADA}","k":"new-account","r":{{}}}}"#),
            None,
        ),
        (format!(r#"{{"u":"{ADA}","k":"new-account"}}"#), None),
        (r#"{"k":"new-account","r":[]}"#.to_string(), None),
        ("[]".to_string(), None),
        ("null".to_string(), None),
        (String::new(), None),
        ("not json".to_string(), None),
        ("5".to_string(), None),
    ];
    let ttl = std::time::Duration::from_secs(60);
    for (stored, expected) in cases {
        store
            .set("identity-sign-up-attempt-probe", stored.clone(), ttl)
            .await?;
        let read = sign_up_attempt::read(&store, "probe").await?;
        assert_eq!(read, expected, "{stored}");
    }
    assert_eq!(sign_up_attempt::read(&store, "never-kept").await?, None);
    Ok(())
}

async fn resend(app: &App, token: &str) -> BoxResult<(StatusCode, Value)> {
    let body = json!({ "data": { "resendToken": token } });
    let (status, _, answer) = app.post(RESEND, body).await?;
    Ok((status, answer))
}

fn reply(
    email_sent: bool,
    already_verified: bool,
    retry_after_seconds: i64,
) -> (StatusCode, Value) {
    let answer = json!({
        "emailSent": email_sent,
        "alreadyVerified": already_verified,
        "retryAfterSeconds": retry_after_seconds,
    });
    (StatusCode::OK, answer)
}

fn invalid() -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "error": INVALID }))
}

/// An answer that says to wait, no longer than `at_most` seconds from `since`.
fn assert_waits((status, answer): (StatusCode, Value), since: DateTime<Utc>, at_most: i64) {
    let moved_on = (Utc::now() - since).num_seconds() + 1;
    let waits = answer["retryAfterSeconds"].as_i64().unwrap_or_default();
    assert!((at_most - moved_on..=at_most).contains(&waits), "{answer}");
    let (_, expected) = reply(false, false, waits);
    assert_eq!((status, answer), (StatusCode::OK, expected));
}

/// Signs up at `email`, as the accounts app does, once its email has gone:
/// the resend token the answer hands the "check your email" page.
async fn sign_up(app: &App, email: &str) -> BoxResult<String> {
    let body = json!({
        "data": {
            "name": "Ada Lovelace",
            "email": email,
            "password": { "_type": "HashedString", "value": password() },
        },
        "miscDataProps": {},
    });
    let (status, _, answer) = app.post("/api/identity/signup", body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    app.outbox().await?;
    let token = answer["_miscData"]["verificationEmailResendToken"].as_str();
    Ok(token.ok_or("no resend token")?.to_string())
}

/// The attempt `token` names.
fn attempt_of(token: &str) -> BoxResult<String> {
    let payload = token.split('.').nth(1).ok_or("no payload")?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload)?)?;
    Ok(claims["n"].as_str().ok_or("no attempt")?.to_string())
}

/// A token for `attempt` at `email`, as a sign-up issued at `issued` would
/// have had.
fn token_at(app: &App, email: &str, attempt: &str, issued: DateTime<Utc>) -> String {
    let key = &app.state.config.token_signing_key;
    generate_sign_up_resend_token(key, email, attempt, issued)
}

/// A token for the attempt `token` names, as if its sign-up had been two
/// minutes ago: its own email's cooldown is over.
fn two_minutes_on(app: &App, email: &str, token: &str) -> BoxResult<String> {
    let issued = Utc::now() - Duration::minutes(2);
    Ok(token_at(app, email, &attempt_of(token)?, issued))
}

/// An attempt of `kind` for `account`, whose token was issued at `issued`,
/// resent at each of `resent`: its token.
pub async fn attempt(
    app: &App,
    account: &str,
    email: &str,
    kind: SignUpAttemptKind,
    issued: DateTime<Utc>,
    resent: &[DateTime<Utc>],
) -> BoxResult<String> {
    let challenges = &*app.state.challenges;
    let attempt_id = sign_up_attempt::new_attempt_id();
    sign_up_attempt::record(challenges, &attempt_id, account, kind).await?;
    let expires = issued + Duration::days(1);
    for at in resent {
        let record = sign_up_attempt::read(challenges, &attempt_id).await?;
        let record = record.ok_or("not kept")?;
        sign_up_attempt::note_resend(challenges, &attempt_id, &record, *at, expires).await?;
    }
    Ok(token_at(app, email, &attempt_id, issued))
}

/// `token` with its signature's first character changed.
pub fn forged(token: &str) -> BoxResult<String> {
    let (signed, sig) = token.rsplit_once('.').ok_or("no signature")?;
    let other = if sig.starts_with('A') { "B" } else { "A" };
    Ok(format!("{signed}.{other}{}", &sig[1..]))
}

/// An account at `email`, unverified, with a password.
async fn unverified(app: &App, email: &str) -> BoxResult<String> {
    let mut account = user(email, &["Resend", "Password", "7"].join("-"))?;
    account.is_email_verified = false;
    Ok(app.store.upsert_user(account).await?.id)
}

async fn a_new_account_is_sent_its_verification_link_again() -> TestResult {
    let app = App::cloud()?;
    let signed_up = Utc::now();
    let token = sign_up(&app, "Ada@Example.com").await?;
    assert_eq!(app.outbox().await?.len(), 1);
    // The sign-up's own email has only just gone.
    assert_waits(resend(&app, &token).await?, signed_up, 60);
    let later = two_minutes_on(&app, "ada@example.com", &token)?;
    let asked = Utc::now();
    assert_eq!(resend(&app, &later).await?, reply(true, false, 60));
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1].kind, AccountMailKind::SignUpWelcome);
    assert_eq!(sent[1].to, "ada@example.com");
    assert_eq!(sent[1].subject, "Please verify email.");
    let mailed = sent[1].link.as_deref().unwrap_or_default();
    let fresh = mailed.rsplit('/').next().unwrap_or_default();
    let fresh = app.store.find_email_verification_token(fresh).await?;
    let ada = app.account("ada@example.com").await?;
    assert_eq!(fresh.map(|link| link.user_id), Some(ada.id.clone()));
    // Counted for the attempt, and the email just sent is waited for.
    let record = sign_up_attempt::read(&*app.state.challenges, &attempt_of(&token)?).await?;
    let record = record.ok_or("not kept")?;
    assert_eq!(record.user_id, ada.id);
    assert_eq!(record.kind, SignUpAttemptKind::NewAccount);
    assert_eq!(record.resent_at.len(), 1);
    assert_waits(resend(&app, &later).await?, asked, 60);
    assert_eq!(app.outbox().await?.len(), 2);
    Ok(())
}

async fn what_a_sign_up_sent_is_what_is_sent_again() -> TestResult {
    let app = App::cloud()?;
    app.store
        .upsert_user(user("taken@example.com", "Existing-Password-1")?)
        .await?;
    let mut invited = user("invited@example.com", "unused")?;
    invited.password_hash = String::new();
    invited.password_salt = None;
    let invited = app.store.upsert_user(invited).await?;
    let cases = [
        ("taken@example.com", AccountMailKind::AccountAlreadyExists),
        ("invited@example.com", AccountMailKind::CompleteRegistration),
    ];
    for (email, kind) in cases {
        let token = sign_up(&app, email).await?;
        let later = two_minutes_on(&app, email, &token)?;
        assert_eq!(
            resend(&app, &later).await?,
            reply(true, false, 60),
            "{email}"
        );
        let sent = app.outbox().await?;
        let last_two: Vec<_> = sent[sent.len() - 2..]
            .iter()
            .map(|mail| (&mail.kind, mail.to.as_str()))
            .collect();
        assert_eq!(last_two, vec![(&kind, email), (&kind, email)], "{sent:?}");
    }
    let sent = app.outbox().await?;
    let link = sent
        .last()
        .and_then(|mail| mail.link.clone())
        .unwrap_or_default();
    let prefix =
        "https://oneuptime.example.com/accounts/register?email=invited%40example.com&token=";
    assert!(link.starts_with(prefix), "{link}");
    // An invitation claimed since its sign-up is told it has an account.
    let mut claimed = invited.clone();
    claimed.password_hash = app.account("taken@example.com").await?.password_hash;
    app.store.upsert_user(claimed).await?;
    let issued = Utc::now() - Duration::minutes(10);
    let kind = SignUpAttemptKind::UnclaimedAccount;
    let token = attempt(&app, &invited.id, "invited@example.com", kind, issued, &[]).await?;
    app.state
        .challenges
        .take(&format!(
            "identity-verification-email-resend-{}",
            invited.id
        ))
        .await?;
    assert_eq!(resend(&app, &token).await?, reply(true, false, 60));
    let sent = app.outbox().await?;
    let last = sent.last().map(|mail| (&mail.kind, mail.to.as_str()));
    assert_eq!(
        last,
        Some((
            &AccountMailKind::AccountAlreadyExists,
            "invited@example.com"
        ))
    );
    // Each of the three that somebody has an account says when and from where it was asked for.
    assert_eq!(app.mailer.origins().len(), 3);
    Ok(())
}

async fn a_new_account_verified_since_is_told_so() -> TestResult {
    let app = App::cloud()?;
    let token = sign_up(&app, "ada@example.com").await?;
    let sent = app.outbox().await?;
    let link = sent[0].link.as_deref().unwrap_or_default();
    let welcome = link.rsplit('/').next().unwrap_or_default().to_string();
    // A mail scanner opens the link, and then the person it was sent to.
    for _ in 0..2 {
        let given = json!({ "password": password() });
        let (status, _, answer) = open(&app, &welcome, given, &[]).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let later = two_minutes_on(&app, "ada@example.com", &token)?;
    for token in [&token, &later] {
        assert_eq!(resend(&app, token).await?, reply(false, true, 0));
    }
    // So is the link it was verified with.
    let body = json!({ "data": { "verificationToken": welcome } });
    let (status, _, answer) = app.post(RESEND, body).await?;
    assert_eq!((status, answer), reply(false, true, 0));
    // An account that had signed up is sent its email whether or not its
    // address is verified: that is not what the sign-up asked about.
    let taken = app
        .store
        .upsert_user(user("taken@example.com", "Existing-Password-1")?)
        .await?;
    let issued = Utc::now() - Duration::minutes(10);
    let kind = SignUpAttemptKind::ExistingAccount;
    let token = attempt(&app, &taken.id, "taken@example.com", kind, issued, &[]).await?;
    assert_eq!(resend(&app, &token).await?, reply(true, false, 60));
    let sent = app.outbox().await?;
    let kinds: Vec<_> = sent.iter().map(|mail| &mail.kind).collect();
    let expected = [
        AccountMailKind::SignUpWelcome,
        AccountMailKind::EmailVerified,
        AccountMailKind::AccountAlreadyExists,
    ];
    assert_eq!(kinds, expected.iter().collect::<Vec<_>>());
    Ok(())
}

async fn a_token_for_nothing_kept_or_another_address_asks_for_nothing() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let issued = Utc::now() - Duration::minutes(10);
    let kind = SignUpAttemptKind::NewAccount;
    let live = attempt(&app, &ada, "ada@example.com", kind, issued, &[]).await?;
    let attempt_id = attempt_of(&live)?;
    let never_kept = token_at(
        &app,
        "ada@example.com",
        &sign_up_attempt::new_attempt_id(),
        issued,
    );
    let another_address = token_at(&app, "grace@example.com", &attempt_id, issued);
    let expired = token_at(
        &app,
        "ada@example.com",
        &attempt_id,
        issued - Duration::days(1),
    );
    let forged = forged(&live)?;
    let nobody = attempt(
        &app,
        &Uuid::new_v4().to_string(),
        "nobody@example.com",
        kind,
        issued,
        &[],
    )
    .await?;
    for token in [&never_kept, &another_address, &expired, &forged, &nobody] {
        assert_eq!(resend(&app, token).await?, invalid(), "{token}");
    }
    // An account that has moved away from the address it signed up with is
    // sent nothing on its strength.
    let mut moved = app.account("ada@example.com").await?;
    moved.email = "ada@new.example.com".to_string();
    app.store.upsert_user(moved).await?;
    assert_eq!(resend(&app, &live).await?, invalid());
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_sign_up_token_asks_for_three_emails() -> TestResult {
    let app = App::cloud()?;
    let issued = Utc::now() - Duration::hours(3);
    let ago = |minutes: i64| Utc::now() - Duration::minutes(minutes);
    let kind = SignUpAttemptKind::NewAccount;
    let ada = unverified(&app, "ada@example.com").await?;
    let three = [ago(170), ago(120), ago(60)];
    let spent = attempt(&app, &ada, "ada@example.com", kind, issued, &three).await?;
    assert_eq!(resend(&app, &spent).await?, invalid());
    let grace = unverified(&app, "grace@example.com").await?;
    let two = [ago(170), ago(120)];
    let two = attempt(&app, &grace, "grace@example.com", kind, issued, &two).await?;
    assert_eq!(resend(&app, &two).await?, reply(true, false, 60));
    let record = sign_up_attempt::read(&*app.state.challenges, &attempt_of(&two)?).await?;
    assert_eq!(record.map(|record| record.resent_at.len()), Some(3));
    assert_eq!(app.outbox().await?.len(), 1);
    // The cooldown counts from the attempt's last email.
    let just_now = [ago(170), ago(0)];
    let recently = attempt(&app, &ada, "ada@example.com", kind, issued, &just_now).await?;
    let (status, answer) = resend(&app, &recently).await?;
    let waits = answer["retryAfterSeconds"].as_i64().unwrap_or_default();
    assert!((59..=60).contains(&waits), "{answer}");
    assert_eq!((status, answer), reply(false, false, waits));
    Ok(())
}

async fn a_sign_up_resend_waits_for_a_request_already_sending() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let issued = Utc::now() - Duration::minutes(10);
    let kind = SignUpAttemptKind::NewAccount;
    let token = attempt(&app, &ada, "ada@example.com", kind, issued, &[]).await?;
    let now = Utc::now();
    let claimed = (now - Duration::seconds(20)).timestamp_millis();
    let fence = format!("identity-verification-email-resend-{ada}");
    let held = std::time::Duration::from_secs(60);
    let claim = format!("{claimed}:{}", Uuid::new_v4());
    app.state.challenges.set(&fence, claim, held).await?;
    assert_waits(resend(&app, &token).await?, now, 40);
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

/// A fence whose claim time cannot be read is still another request's
/// claim: the sign-up's email is not sent again while it stands.
async fn a_sign_up_resend_sends_nothing_past_a_fence_it_cannot_read() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let issued = Utc::now() - Duration::minutes(10);
    let kind = SignUpAttemptKind::NewAccount;
    let token = attempt(&app, &ada, "ada@example.com", kind, issued, &[]).await?;
    let fence = format!("identity-verification-email-resend-{ada}");
    let held = std::time::Duration::from_secs(60);
    let claim = r#"{"claimedAt":0,"claim":"another request"}"#.to_string();
    app.state.challenges.set(&fence, claim, held).await?;
    assert_eq!(resend(&app, &token).await?, reply(false, false, 60));
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_sign_up_resend_without_its_cache_is_refused() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let app = App::with_challenges(config, Arc::new(FailingChallengeStore))?;
    let issued = Utc::now() - Duration::minutes(10);
    let token = token_at(&app, "ada@example.com", NODE_ATTEMPT, issued);
    let unavailable = "Unable to send a verification email right now. Please try again shortly.";
    assert_eq!(
        resend(&app, &token).await?,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": unavailable })
        )
    );
    Ok(())
}

/// A challenge store that keeps nothing new, but claims and reads.
#[derive(Debug, Default)]
struct NoWrites(Arc<InMemoryChallengeStore>);

#[async_trait]
impl ChallengeStore for NoWrites {
    async fn set(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<(), AuthError> {
        Err(AuthError::ServiceUnavailable("No writes.".to_string()))
    }

    async fn set_nx(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<bool, AuthError> {
        self.0.set_nx(key, value, ttl).await
    }

    async fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
        self.0.get(key).await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, AuthError> {
        self.0.take(key).await
    }

    async fn take_if_json_matches(
        &self,
        key: &str,
        expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError> {
        self.0.take_if_json_matches(key, expected).await
    }

    async fn take_if_equals(&self, key: &str, expected: &str) -> Result<bool, AuthError> {
        self.0.take_if_equals(key, expected).await
    }
}

/// A resend the cache cannot count has sent its email all the same: the
/// fence still holds its cooldown.
async fn a_sign_up_resend_that_cannot_be_counted_still_sends() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let kept = Arc::new(InMemoryChallengeStore::new());
    let app = App::with_challenges(config, Arc::new(NoWrites(kept.clone())))?;
    let ada = unverified(&app, "ada@example.com").await?;
    let attempt_id = sign_up_attempt::new_attempt_id();
    let kind = SignUpAttemptKind::NewAccount;
    sign_up_attempt::record(&*kept, &attempt_id, &ada, kind).await?;
    let issued = Utc::now() - Duration::minutes(10);
    let token = token_at(&app, "ada@example.com", &attempt_id, issued);
    assert_eq!(resend(&app, &token).await?, reply(true, false, 60));
    assert_eq!(app.outbox().await?.len(), 1);
    let record = sign_up_attempt::read(&*kept, &attempt_id).await?;
    assert_eq!(record.map(|record| record.resent_at.len()), Some(0));
    assert_eq!(resend(&app, &token).await?.1["emailSent"], json!(false));
    Ok(())
}

async fn a_sign_up_email_that_did_not_go_is_not_waited_for() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let issued = Utc::now() - Duration::minutes(10);
    let kind = SignUpAttemptKind::NewAccount;
    let token = attempt(&app, &ada, "ada@example.com", kind, issued, &[]).await?;
    app.store.simulate_account_store_outage(true);
    let (status, _) = resend(&app, &token).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    app.store.simulate_account_store_outage(false);
    assert!(app.outbox().await?.is_empty());
    // Nothing went, so it was not counted either.
    let record = sign_up_attempt::read(&*app.state.challenges, &attempt_of(&token)?).await?;
    assert_eq!(record.map(|record| record.resent_at.len()), Some(0));
    assert_eq!(resend(&app, &token).await?, reply(true, false, 60));
    Ok(())
}

async fn a_failed_mail_delivery_on_sign_up_resend_returns_503_and_does_not_burn_cooldown_or_cap(
) -> TestResult {
    let app = App::cloud()?;
    let issued = Utc::now() - Duration::minutes(10);
    let unavailable = "Unable to send a verification email right now. Please try again shortly.";

    // 1. New account (SignUpWelcome)
    let ada = unverified(&app, "ada@example.com").await?;
    let token_new = attempt(
        &app,
        &ada,
        "ada@example.com",
        SignUpAttemptKind::NewAccount,
        issued,
        &[],
    )
    .await?;

    // 2. Unclaimed invited account (CompleteRegistration)
    let mut grace_user = user("grace@example.com", "unused")?;
    grace_user.password_hash = String::new();
    grace_user.password_salt = None;
    let grace = grace_user.id.clone();
    app.store.upsert_user(grace_user).await?;
    let token_unclaimed = attempt(
        &app,
        &grace,
        "grace@example.com",
        SignUpAttemptKind::UnclaimedAccount,
        issued,
        &[],
    )
    .await?;

    // 3. Existing registered account (AccountAlreadyExists via try_send_asked_from)
    let linus_user = user("linus@example.com", "Existing-Password-1")?;
    let linus = linus_user.id.clone();
    app.store.upsert_user(linus_user).await?;
    let token_existing = attempt(
        &app,
        &linus,
        "linus@example.com",
        SignUpAttemptKind::ExistingAccount,
        issued,
        &[],
    )
    .await?;

    let cases = [
        (&ada, &token_new, AccountMailKind::SignUpWelcome, true),
        (
            &grace,
            &token_unclaimed,
            AccountMailKind::CompleteRegistration,
            true,
        ),
        (
            &linus,
            &token_existing,
            AccountMailKind::AccountAlreadyExists,
            false,
        ),
    ];

    for (user_id, token, expected_kind, mints_link) in cases {
        let before_tokens = app
            .store
            .email_verification_send_times(user_id, Utc::now() - Duration::hours(1), 20)
            .await?;
        let before_outbox = app.outbox().await?.len();

        app.mailer
            .set_try_send_error(Some(AccountMailError::DeliveryFailed(
                "SMTP connection refused".to_string(),
            )));
        for _ in 0..2 {
            assert_eq!(
                resend(&app, token).await?,
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({ "error": unavailable })
                )
            );
        }
        assert_eq!(app.outbox().await?.len(), before_outbox);
        let record = sign_up_attempt::read(&*app.state.challenges, &attempt_of(token)?).await?;
        assert_eq!(record.map(|record| record.resent_at.len()), Some(0));
        if mints_link {
            let after_fail_tokens = app
                .store
                .email_verification_send_times(user_id, Utc::now() - Duration::hours(1), 20)
                .await?;
            assert_eq!(after_fail_tokens.len(), before_tokens.len());
        }

        // Mail recovers: retry immediately succeeds and sends the expected template.
        app.mailer.set_try_send_error(None);
        assert_eq!(resend(&app, token).await?, reply(true, false, 60));
        let sent = app.outbox().await?;
        assert_eq!(sent.len(), before_outbox + 1);
        assert_eq!(
            sent.last().map(|mail| mail.kind),
            Some(expected_kind),
            "{expected_kind:?}"
        );
    }
    assert_eq!(app.mailer.origins().len(), 1);
    Ok(())
}

ou_auth::twin_tests!(
    a_new_account_is_sent_its_verification_link_again,
    what_a_sign_up_sent_is_what_is_sent_again,
    a_new_account_verified_since_is_told_so,
    a_token_for_nothing_kept_or_another_address_asks_for_nothing,
    a_sign_up_token_asks_for_three_emails,
    a_sign_up_resend_waits_for_a_request_already_sending,
    a_sign_up_resend_sends_nothing_past_a_fence_it_cannot_read,
    a_sign_up_resend_without_its_cache_is_refused,
    a_sign_up_resend_that_cannot_be_counted_still_sends,
    a_sign_up_email_that_did_not_go_is_not_waited_for,
    a_failed_mail_delivery_on_sign_up_resend_returns_503_and_does_not_burn_cooldown_or_cap,
);
