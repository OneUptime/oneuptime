//! Sending a verification email again, as Node's `/resend-verification-email`
//! does (#13937): a credential - the link that was mailed, or a resend token -
//! asks for at most three, an account is sent one a minute and five an hour,
//! and two requests at once send one email. The token and the policy's
//! answers are the ones Node's own code gives.

use crate::common::{user, App, TestResult, HOST, SECRET};
use async_trait::async_trait;
use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use ou_auth::account_mail::{AccountMailError, AccountMailKind};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::passkeys::{ChallengeStore, FailingChallengeStore, InMemoryChallengeStore};
use ou_auth::router::{EmailVerificationTokenRecord, IdentityStore};
use ou_auth::verification_resend::{
    evaluate, fence_retry_after_seconds, verify_resend_token, ResendDecision, ResendTokenClaims,
    RESEND_TOKEN_KEY_LABEL,
};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::Arc;
use uuid::Uuid;

const RESEND: &str = "/api/identity/resend-verification-email";
const INVALID: &str = "This verification request is no longer valid. Sign in with your email and password and we will send you a new verification link.";

/// The `ENCRYPTION_SECRET` Node signed [`NODE_TOKEN`] with.
const NODE_SECRET: &str = concat!("probe-", "signing-secret-for-resend-tests");
/// What Node's `VerificationEmailResendToken.generate` gave for
/// `6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d2e` and `Ada@Example.com` at
/// 2026-12-13T09:43:00Z.
const NODE_TOKEN: &str = concat!(
    "v1.eyJ2IjoxLCJ1IjoiNmYxYjhjMmUtNGQzYS00YjVjLTlkOGUtN2Y2YTViNGMzZDJlIiwiZSI6ImFkYUBleGFtcGxlLmNvbSIsImkiOjE3OTcxNTQ5ODAwMDAsIngiOjE3OTcyNDEzODAwMDB9",
    ".SdZqfYR2KSG4udjum2P1TmJbtVAFp5Mbo69ih3yQthg"
);
const NODE_ISSUED_AT: &str = "2026-12-13T09:43:00Z";

type BoxResult<T> = Result<T, Box<dyn std::error::Error>>;

fn at(text: &str) -> BoxResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// A token whose payload is `claims`, signed as Node signs one with `key`.
fn signed(key: &TokenSigningKey, claims: &str) -> BoxResult<String> {
    let payload = URL_SAFE_NO_PAD.encode(claims);
    Ok(format!("v1.{payload}.{}", signature(key, &payload)?))
}

fn signature(key: &TokenSigningKey, payload: &str) -> BoxResult<String> {
    let derived = key.derive_key(RESEND_TOKEN_KEY_LABEL);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&derived).map_err(|e| e.to_string())?;
    mac.update(format!("v1.{payload}").as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

/// A live token for `account` and `email`, issued at `issued`.
fn token_for(app: &App, account: &str, email: &str, issued: DateTime<Utc>) -> BoxResult<String> {
    let issued = issued.timestamp_millis();
    let claims = json!({ "v": 1, "u": account, "e": email, "i": issued, "x": issued + 86_400_000 });
    signed(&app.state.config.token_signing_key, &claims.to_string())
}

#[test]
fn nodes_resend_token_is_read_as_node_reads_it() -> TestResult {
    let key = TokenSigningKey::from_encryption_secret(Some(NODE_SECRET));
    let issued = at(NODE_ISSUED_AT)?;
    let claims = ResendTokenClaims {
        user_id: "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d2e".to_string(),
        email: "ada@example.com".to_string(),
        issued_at: issued,
    };
    assert_eq!(
        verify_resend_token(&key, NODE_TOKEN, issued),
        Some(claims.clone())
    );
    // Up to five minutes of another clock running ahead is allowed.
    let early = issued - Duration::minutes(5);
    assert_eq!(verify_resend_token(&key, NODE_TOKEN, early), Some(claims));
    let earlier = early - Duration::milliseconds(1);
    assert_eq!(verify_resend_token(&key, NODE_TOKEN, earlier), None);
    // A day, then never again.
    let last = issued + Duration::days(1) - Duration::milliseconds(1);
    assert!(verify_resend_token(&key, NODE_TOKEN, last).is_some());
    let expired = issued + Duration::days(1);
    assert_eq!(verify_resend_token(&key, NODE_TOKEN, expired), None);
    // Another installation's key, or one changed character, is a forgery.
    let other = TokenSigningKey::from_encryption_secret(Some(SECRET));
    assert_eq!(verify_resend_token(&other, NODE_TOKEN, issued), None);
    let forged = format!("{}w", &NODE_TOKEN[..NODE_TOKEN.len() - 1]);
    assert_eq!(verify_resend_token(&key, &forged, issued), None);
    Ok(())
}

#[test]
fn a_resend_token_is_read_only_in_nodes_shape() -> TestResult {
    let key = TokenSigningKey::from_encryption_secret(Some(NODE_SECRET));
    let now = at(NODE_ISSUED_AT)?;
    let ada = "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d2e";
    let good = format!(
        r#"{{"v":1,"u":"{ada}","e":"ada@example.com","i":1797154980000,"x":1797241380000}}"#
    );
    assert!(verify_resend_token(&key, &signed(&key, &good)?, now).is_some());
    let body = NODE_TOKEN.trim_start_matches("v1.");
    let (payload, sig) = body.split_once('.').ok_or("no signature")?;
    let shapes = [
        format!("v2.{body}"),
        format!("v1.{payload}+.{sig}"),
        format!("v1.{payload}.{}", &sig[1..]),
        format!("v1..{sig}"),
        format!("v1.{payload}"),
        format!(
            "v1.{}.{}",
            "A".repeat(901),
            signature(&key, &"A".repeat(901))?
        ),
        format!("v1.A.{}", signature(&key, "A")?),
    ];
    for shape in &shapes {
        assert_eq!(verify_resend_token(&key, shape, now), None, "{shape}");
    }
    let claims = [
        "not json".to_string(),
        "[1]".to_string(),
        good.replace(r#""v":1"#, r#""v":2"#),
        good.replace(ada, "6f1b8c2e"),
        good.replace("ada@example.com", "not-an-address"),
        good.replace("1797154980000", "1797154980000.5"),
        good.replace("1797154980000", "9007199254740992"),
        good.replace(r#","x":1797241380000"#, ""),
        good.replace(r#""i":1797154980000"#, r#""i":"1797154980000""#),
        // Safe, but no instant: Node's Date is invalid too, and refuses.
        good.replace("1797154980000", "-9007199254740991"),
    ];
    for claim in &claims {
        assert_eq!(
            verify_resend_token(&key, &signed(&key, claim)?, now),
            None,
            "{claim}"
        );
    }
    Ok(())
}

/// `VerificationEmailResendPolicy.evaluate`'s own answers, at
/// 2026-12-13T09:43:00Z, for sends that many seconds before.
#[test]
fn the_policy_decides_as_node_does() -> TestResult {
    let now = at(NODE_ISSUED_AT)?;
    let ago = |seconds: f64| now - Duration::milliseconds((seconds * 1000.0) as i64);
    let fresh = ago(1.0);
    let cooling = |retry_after_seconds| ResendDecision::CoolingDown {
        retry_after_seconds,
    };
    let cases: [(&str, Vec<DateTime<Utc>>, ResendDecision); 8] = [
        ("none", vec![], ResendDecision::Allowed),
        ("cooling", vec![ago(20.5)], cooling(40)),
        ("cooled", vec![ago(60.0)], ResendDecision::Allowed),
        (
            "four in the hour",
            [3000.0, 2000.0, 1000.0, 100.0].map(ago).to_vec(),
            ResendDecision::Allowed,
        ),
        (
            "five in the hour",
            [3500.2, 3000.0, 2000.0, 1000.0, 100.0].map(ago).to_vec(),
            cooling(100),
        ),
        (
            "six in the hour",
            [3599.0, 3500.2, 3000.0, 2000.0, 1000.0, 100.0]
                .map(ago)
                .to_vec(),
            cooling(100),
        ),
        (
            "five, one of them just now",
            [3590.0, 3000.0, 2000.0, 1000.0, 10.0].map(ago).to_vec(),
            cooling(50),
        ),
        (
            "one ahead of this clock",
            vec![now + Duration::seconds(5)],
            cooling(60),
        ),
    ];
    for (case, sends, decision) in cases {
        assert_eq!(evaluate(&sends, fresh, now), decision, "{case}");
    }
    let issued = now - Duration::hours(2);
    let exhausted = [7000.0, 6000.0, 5000.0].map(ago);
    assert_eq!(
        evaluate(&exhausted, issued, now),
        ResendDecision::CredentialExhausted
    );
    let two_since = [8000.0, 6000.0, 5000.0].map(ago);
    assert_eq!(evaluate(&two_since, issued, now), ResendDecision::Allowed);
    Ok(())
}

/// What Node's `readVerificationEmailResendFenceClaimedAtMs` and the wait
/// the route computes from it gave for these fences at 2026-12-13T09:43:00Z:
/// the seconds to wait, or nothing it can read.
#[test]
fn a_fence_is_read_as_node_reads_it() -> TestResult {
    let now = at(NODE_ISSUED_AT)?;
    let cases = [
        ("1797154960000:3f0c", Some(40)),
        ("1797154980500:3f0c", Some(60)),
        ("1797154920500:3f0c", Some(1)),
        ("1797154900000:3f0c", Some(1)),
        ("1797154960000", Some(40)),
        ("", None),
        (":3f0c", None),
        ("12345678901234567:3f0c", None),
        ("9007199254740992:3f0c", None),
        ("9007199254740991:3f0c", Some(60)),
        ("-5:3f0c", None),
        ("+5:3f0c", None),
        (" 5:3f0c", None),
        (r#"{"claimedAt":0,"claim":"x"}"#, None),
        ("0001797154960000:3f0c", Some(40)),
        ("1797154979999:3f0c", Some(60)),
        ("1797154920000:3f0c", Some(1)),
        ("1797154920001:3f0c", Some(1)),
    ];
    for (fence, wait) in cases {
        assert_eq!(fence_retry_after_seconds(fence, now), wait, "{fence:?}");
    }
    Ok(())
}

/// An unverified account at `email`.
async fn unverified(app: &App, email: &str) -> BoxResult<String> {
    let mut account = user(email, &["Resend", "Password", "7"].join("-"))?;
    account.is_email_verified = false;
    Ok(app.store.upsert_user(account).await?.id)
}

/// A link mailed to `account`'s address at `created`, expired a day later.
async fn link(app: &App, account: &str, created: DateTime<Utc>) -> BoxResult<String> {
    let found = app.store.find_user_by_id(account).await?;
    let email = found.map(|account| account.email).unwrap_or_default();
    link_to(app, account, &email, created).await
}

/// A link mailed to `account` at `email`.
async fn link_to(
    app: &App,
    account: &str,
    email: &str,
    created: DateTime<Utc>,
) -> BoxResult<String> {
    let token = Uuid::new_v4().to_string();
    app.store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: token.clone(),
            user_id: account.to_string(),
            email: email.to_string(),
            expires_at: created + Duration::days(1),
            created_at: created,
        })
        .await?;
    Ok(token)
}

async fn resend(app: &App, body: Value) -> BoxResult<(StatusCode, Value)> {
    let (status, _, answer) = app.post(RESEND, body).await?;
    Ok((status, answer))
}

fn with_link(token: &str) -> Value {
    json!({ "data": { "verificationToken": token } })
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

/// Node's refusal, which its route throws: `{"error": text}`.
fn thrown(text: &str) -> Value {
    json!({ "error": text })
}

fn invalid() -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, thrown(INVALID))
}

async fn an_expired_link_asks_for_another_once_a_minute() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    let asked = Utc::now();
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        reply(true, false, 60)
    );
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].kind, AccountMailKind::VerifyEmail);
    assert_eq!(sent[0].to, "ada@example.com");
    assert_eq!(sent[0].subject, "Please verify email.");
    let mailed = sent[0].link.clone().unwrap_or_default();
    let fresh = mailed.rsplit('/').next().unwrap_or_default();
    let fresh = app.store.find_email_verification_token(fresh).await?;
    assert_eq!(fresh.map(|link| link.user_id), Some(ada.clone()));
    // The email just sent is waited for.
    let answer = resend(&app, with_link(&expired)).await?;
    assert_waits(answer, asked, 60);
    assert_eq!(app.outbox().await?.len(), 1);
    Ok(())
}

async fn an_email_sent_twenty_seconds_ago_is_waited_for() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    let now = Utc::now();
    link(&app, &ada, now - Duration::seconds(20)).await?;
    let answer = resend(&app, with_link(&expired)).await?;
    assert_waits(answer, now, 40);
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

/// A wait of `at_most` seconds from `since`, less the time the clock moved
/// on while a loaded database kept the history.
fn assert_waits((status, answer): (StatusCode, Value), since: DateTime<Utc>, at_most: i64) {
    let moved_on = (Utc::now() - since).num_seconds() + 1;
    let waits = answer["retryAfterSeconds"].as_i64().unwrap_or_default();
    assert!((at_most - moved_on..=at_most).contains(&waits), "{answer}");
    let (_, expected) = reply(false, false, waits);
    assert_eq!((status, answer), (StatusCode::OK, expected));
}

async fn an_account_is_sent_five_emails_an_hour() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let now = Utc::now();
    for minutes in [50, 45, 40, 35] {
        link(&app, &ada, now - Duration::minutes(minutes)).await?;
    }
    // The link asking was the fifth: none were sent after it, but the
    // account waits until the first of the five is an hour old.
    let fifth = link(&app, &ada, now - Duration::minutes(30)).await?;
    let answer = resend(&app, with_link(&fifth)).await?;
    assert_waits(answer, now, 600);
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_credential_asks_for_three_emails() -> TestResult {
    let app = App::cloud()?;
    let now = Utc::now();
    let ada = unverified(&app, "ada@example.com").await?;
    let asked = link(&app, &ada, now - Duration::hours(2)).await?;
    for minutes in [100, 90, 80] {
        link(&app, &ada, now - Duration::minutes(minutes)).await?;
    }
    assert_eq!(resend(&app, with_link(&asked)).await?, invalid());
    assert!(app.outbox().await?.is_empty());
    // One that asked for two may ask for a third.
    let grace = unverified(&app, "grace@example.com").await?;
    let asked = link(&app, &grace, now - Duration::hours(2)).await?;
    for minutes in [100, 90] {
        link(&app, &grace, now - Duration::minutes(minutes)).await?;
    }
    assert_eq!(
        resend(&app, with_link(&asked)).await?,
        reply(true, false, 60)
    );
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, "grace@example.com");
    Ok(())
}

async fn two_requests_at_once_send_one_email() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    let asked = Utc::now();
    let (first, second) = tokio::join!(
        resend(&app, with_link(&expired)),
        resend(&app, with_link(&expired))
    );
    let [waited, sent] = {
        let mut replies = [first?, second?];
        replies.sort_by_key(|(_, answer)| answer["emailSent"].as_bool());
        replies
    };
    assert_eq!(sent, reply(true, false, 60));
    // Told to wait by the fence, or by the email it finds already sent.
    assert_waits(waited, asked, 60);
    assert_eq!(app.outbox().await?.len(), 1);
    Ok(())
}

/// Another request's claim on `account`'s fence, as Node writes one.
async fn claim_fence(app: &App, account: &str, claim: &str) -> BoxResult<()> {
    let fence = format!("identity-verification-email-resend-{account}");
    let held = std::time::Duration::from_secs(60);
    assert!(
        app.state
            .challenges
            .set_nx(&fence, claim.to_string(), held)
            .await?
    );
    Ok(())
}

/// A request already sending is read from the fence first: the wait is
/// what is left of the minute since it claimed the fence.
async fn a_request_already_sending_is_waited_for() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    let now = Utc::now();
    let claimed = (now - Duration::seconds(20)).timestamp_millis();
    claim_fence(&app, &ada, &format!("{claimed}:{}", Uuid::new_v4())).await?;
    let answer = resend(&app, with_link(&expired)).await?;
    assert_waits(answer, now, 40);
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

/// A fence whose claim time cannot be read is still another request's
/// claim: nothing is sent while it stands.
async fn a_fence_that_cannot_be_read_still_holds() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    claim_fence(&app, &ada, r#"{"claimedAt":0,"claim":"another request"}"#).await?;
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        reply(false, false, 60)
    );
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_verified_or_blocked_account_is_sent_nothing() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    let mut account = app.account("ada@example.com").await?;
    account.is_email_verified = true;
    app.store.upsert_user(account.clone()).await?;
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        reply(false, true, 0)
    );
    account.is_blocked = true;
    app.store.upsert_user(account).await?;
    let blocked = "Your account has been blocked. Please contact your administrator.";
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        (StatusCode::BAD_REQUEST, thrown(blocked))
    );
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_resend_token_asks_as_a_link_does() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let now = Utc::now();
    let live = token_for(&app, &ada, "ada@example.com", now)?;
    let with_token = |token: &str| json!({ "data": { "resendToken": token } });
    // Forged, expired, for an address the account no longer has, or for
    // nobody: all refused alike.
    let other = TokenSigningKey::from_encryption_secret(Some(NODE_SECRET));
    let issued = now.timestamp_millis();
    let claims =
        json!({ "v": 1, "u": ada, "e": "ada@example.com", "i": issued, "x": issued + 86_400_000 });
    let forged = signed(&other, &claims.to_string())?;
    let expired = token_for(&app, &ada, "ada@example.com", now - Duration::hours(25))?;
    let moved = token_for(&app, &ada, "ada@old.example.com", now)?;
    let nobody = token_for(&app, &Uuid::new_v4().to_string(), "ada@example.com", now)?;
    for token in [&forged, &expired, &moved, &nobody] {
        assert_eq!(resend(&app, with_token(token)).await?, invalid(), "{token}");
    }
    assert!(app.outbox().await?.is_empty());
    assert_eq!(
        resend(&app, with_token(&live)).await?,
        reply(true, false, 60)
    );
    assert_eq!(app.outbox().await?.len(), 1);
    Ok(())
}

async fn only_one_live_credential_of_a_registered_account_asks() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let now = Utc::now();
    let expired = link(&app, &ada, now - Duration::days(2)).await?;
    let token = token_for(&app, &ada, "ada@example.com", now)?;
    let too_old = link(&app, &ada, now - Duration::days(15)).await?;
    let bodies = [
        json!({}),
        json!({ "data": "ada@example.com" }),
        json!({ "data": {} }),
        json!({ "data": { "verificationToken": "", "resendToken": "" } }),
        json!({ "data": { "verificationToken": expired, "resendToken": token } }),
        json!({ "data": { "verificationToken": "not-a-link" } }),
        with_link(&Uuid::new_v4().to_string()),
        with_link(&too_old),
    ];
    for body in bodies {
        assert_eq!(resend(&app, body.clone()).await?, invalid(), "{body}");
    }
    // An invitation nobody has claimed has no password: its way in is the
    // registration link.
    let invited = unverified(&app, "grace@example.com").await?;
    let mut account = app.account("grace@example.com").await?;
    account.password_hash = String::new();
    account.password_salt = None;
    app.store.upsert_user(account).await?;
    let invitation = link(&app, &invited, now - Duration::days(2)).await?;
    assert_eq!(resend(&app, with_link(&invitation)).await?, invalid());
    // A link sent to an address the account no longer has mails nobody.
    let moved = link_to(&app, &ada, "ada@old.example.com", now - Duration::days(2)).await?;
    assert_eq!(resend(&app, with_link(&moved)).await?, invalid());
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_fence_that_cannot_be_claimed_sends_nothing() -> TestResult {
    let config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let app = App::with_challenges(config, Arc::new(FailingChallengeStore))?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    let unavailable = "Unable to send a verification email right now. Please try again shortly.";
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        (StatusCode::SERVICE_UNAVAILABLE, thrown(unavailable))
    );
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn an_email_that_did_not_go_is_not_waited_for() -> TestResult {
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    app.store.simulate_account_store_outage(true);
    let (status, _) = resend(&app, with_link(&expired)).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    app.store.simulate_account_store_outage(false);
    assert!(app.outbox().await?.is_empty());
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        reply(true, false, 60)
    );
    Ok(())
}

/// A challenge store that claims but cannot let go.
#[derive(Debug, Default)]
struct NoRelease(InMemoryChallengeStore);

#[async_trait]
impl ChallengeStore for NoRelease {
    async fn set(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<(), AuthError> {
        self.0.set(key, value, ttl).await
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

    async fn take_if_equals(&self, _key: &str, _expected: &str) -> Result<bool, AuthError> {
        Err(AuthError::ServiceUnavailable("No release.".to_string()))
    }
}

async fn a_fence_that_cannot_be_released_runs_out_on_its_own() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let app = App::with_challenges(config, Arc::new(NoRelease::default()))?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    app.store.simulate_account_store_outage(true);
    let (status, _) = resend(&app, with_link(&expired)).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    app.store.simulate_account_store_outage(false);
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        reply(false, false, 60)
    );
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_failed_mail_delivery_returns_503_removes_the_link_and_releases_the_fence() -> TestResult
{
    let app = App::cloud()?;
    let ada = unverified(&app, "ada@example.com").await?;
    let expired = link(&app, &ada, Utc::now() - Duration::days(2)).await?;
    let before = app
        .store
        .email_verification_send_times(&ada, Utc::now() - Duration::days(3), 20)
        .await?;
    app.mailer
        .set_try_send_error(Some(AccountMailError::DeliveryFailed(
            "SMTP refused connection".to_string(),
        )));

    let unavailable = "Unable to send a verification email right now. Please try again shortly.";
    // Twice in a row: neither burns the cooldown fence or leaves an unsent token behind.
    for _ in 0..2 {
        assert_eq!(
            resend(&app, with_link(&expired)).await?,
            (StatusCode::SERVICE_UNAVAILABLE, thrown(unavailable))
        );
    }
    assert!(app.outbox().await?.is_empty());
    let after_failure = app
        .store
        .email_verification_send_times(&ada, Utc::now() - Duration::days(3), 20)
        .await?;
    assert_eq!(after_failure.len(), before.len());

    // Once mail recovers, the immediate retry succeeds without waiting out a cooldown.
    app.mailer.set_try_send_error(None);
    assert_eq!(
        resend(&app, with_link(&expired)).await?,
        reply(true, false, 60)
    );
    assert_eq!(app.outbox().await?.len(), 1);
    Ok(())
}

ou_auth::twin_tests!(
    an_expired_link_asks_for_another_once_a_minute,
    an_email_sent_twenty_seconds_ago_is_waited_for,
    an_account_is_sent_five_emails_an_hour,
    a_credential_asks_for_three_emails,
    two_requests_at_once_send_one_email,
    a_request_already_sending_is_waited_for,
    a_fence_that_cannot_be_read_still_holds,
    a_verified_or_blocked_account_is_sent_nothing,
    a_resend_token_asks_as_a_link_does,
    only_one_live_credential_of_a_registered_account_asks,
    a_fence_that_cannot_be_claimed_sends_nothing,
    an_email_that_did_not_go_is_not_waited_for,
    a_fence_that_cannot_be_released_runs_out_on_its_own,
    a_failed_mail_delivery_returns_503_removes_the_link_and_releases_the_fence,
);
