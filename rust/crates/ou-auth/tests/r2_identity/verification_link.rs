//! The links that confirm an address (`/accounts/verify-email/{token}`). Anyone can sign up with
//! another person's address and a password of their own, and that person is then emailed a genuine
//! link. Nor need whoever moves an account to a new address be who reads its mailbox. So the link
//! alone turns on no password that may be somebody else's, and moves no account.

use crate::common::{sends_email, user, App, TestResult, HOST};
use crate::provider_pages::set_cookies;
use crate::sign_up_resend::{attempt, forged};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_auth::account_mail::AccountMailKind;
use ou_auth::router::{EmailVerificationTokenRecord, IdentityStore, UserRecord};
use ou_auth::sign_up_attempt::SignUpAttemptKind;
use ou_security::{IdentityRateLimitBucket, IdentityRateLimitConfig};
use serde_json::{json, Value};
use uuid::Uuid;

const ADA: &str = "ada@example.com";
const WRONG: &str = "That is not the password chosen at sign-up. Check it and try again, or verify your email without it.";

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
type Headers<'a> = &'a [(HeaderName, &'a str)];

/// The password each sign-up here chooses, made at run time.
fn chosen() -> String {
    ["Chosen", "At", "Sign", "Up", "19"].join("-")
}

/// The servers that prove an address by email, each with an address to sign up there: OneUptime's
/// cloud, and a self-hosted one that can send email and has its admin.
async fn servers() -> Fallible<[(App, &'static str); 2]> {
    let own = App::new()?;
    let admin = user("admin@example.com", "Old-Password-1")?;
    own.store.upsert_user(admin).await?;
    sends_email(&own);
    Ok([(App::cloud()?, ADA), (own, "grace@example.org")])
}

/// What `app` answers `body` at `route`, sent with `headers`.
async fn post(
    app: &App,
    route: &str,
    headers: Headers<'_>,
    body: &Value,
) -> Fallible<(StatusCode, HeaderMap, Value)> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/identity/{route}"))
        .header(header::CONTENT_TYPE, "application/json");
    for (name, value) in headers {
        request = request.header(name, *value);
    }
    let request = request.body(Body::from(body.to_string()))?;
    let (status, headers, bytes) = app.send(request).await?;
    Ok((status, headers, serde_json::from_slice(&bytes)?))
}

/// The cookies a browser keeps of an answer, as it sends them.
pub fn kept(headers: &HeaderMap) -> Vec<String> {
    let set = set_cookies(headers).into_iter();
    set.filter(|cookie| !cookie.contains("Expires=Thu, 01 Jan 1970"))
        .filter_map(|cookie| cookie.split(';').next().map(str::to_string))
        .collect()
}

/// Signs `email` up with [`chosen`] in a browser that sends `headers`: what it answers, and what
/// that browser keeps.
async fn sign_up(app: &App, email: &str, headers: Headers<'_>) -> Fallible<(Value, HeaderMap)> {
    let form = json!({
        "data": { "name": "Ada Lovelace", "email": email, "password": chosen() },
        "miscDataProps": {},
    });
    let (status, headers, answer) = post(app, "signup", headers, &form).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok((answer, headers))
}

/// The token of the link that the sign-up of `email` was emailed.
async fn mailed(app: &App, email: &str) -> Fallible<String> {
    let sent = app.outbox().await?;
    let welcome = sent
        .iter()
        .find(|mail| mail.to == email && mail.kind == AccountMailKind::SignUpWelcome);
    let link = welcome.and_then(|mail| mail.link.as_deref());
    let token = link.and_then(|link| link.rsplit('/').next());
    Ok(token.ok_or("no link")?.to_string())
}

/// What opening the link of `token` answers a browser that keeps `cookies`, with `given` filled in
/// on its page.
pub async fn open(
    app: &App,
    token: &str,
    given: Value,
    cookies: &[String],
) -> Fallible<(StatusCode, HeaderMap, Value)> {
    let body = json!({
        "data": { "token": { "_type": "ObjectID", "value": token } },
        "miscDataProps": given,
    });
    let jar = cookies.join("; ");
    let sent = [(header::COOKIE, jar.as_str())];
    let sent: Headers<'_> = if cookies.is_empty() { &[] } else { &sent };
    post(app, "verify-email", sent, &body).await
}

/// Whether `email` signs in with [`chosen`].
async fn takes_the_chosen_password(app: &App, email: &str) -> Fallible<bool> {
    let login = json!({ "data": { "email": email, "password": chosen() } });
    Ok(post(app, "login", &[], &login).await?.0 == StatusCode::OK)
}

/// How often `email` was told that it is verified.
async fn told_verified(app: &App, email: &str) -> Fallible<usize> {
    let sent = app.outbox().await?.into_iter();
    Ok(sent
        .filter(|mail| mail.to == email && mail.kind == AccountMailKind::EmailVerified)
        .count())
}

/// The answer that only asks for the password, for `email`.
fn asks_for_the_password(email: &str) -> (StatusCode, Value) {
    let asked = json!({ "email": email, "passwordRequired": true });
    (StatusCode::OK, json!({ "_miscData": asked }))
}

/// A stranger signs up with Ada's address, and she opens the genuine link, or a mail scanner does.
/// Nothing is turned on by that, however often: she is asked for the password.
async fn the_link_alone_turns_on_no_password_somebody_else_may_have_chosen() -> TestResult {
    for (app, email) in servers().await? {
        sign_up(&app, email, &[]).await?;
        let token = mailed(&app, email).await?;
        for _ in 0..2 {
            let (status, _, answer) = open(&app, &token, json!({}), &[]).await?;
            assert_eq!((status, answer), asks_for_the_password(email));
            assert!(!app.account(email).await?.is_email_verified);
            assert!(!takes_the_chosen_password(&app, email).await?);
        }
        assert_eq!(told_verified(&app, email).await?, 0);
    }
    Ok(())
}

/// Anywhere but in the browser that signed up, the password says who chose it: it goes on working.
/// Another one changes nothing, and leaves the link as it was.
async fn whoever_knows_the_password_keeps_it() -> TestResult {
    for (app, email) in servers().await? {
        sign_up(&app, email, &[]).await?;
        let token = mailed(&app, email).await?;
        let wrong = json!({ "password": "Not-The-One-Chosen-1" });
        let (status, _, answer) = open(&app, &token, wrong, &[]).await?;
        let refused = json!({ "message": WRONG });
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
        assert!(!app.account(email).await?.is_email_verified);

        let typed = json!({ "password": { "_type": "HashedString", "value": chosen() } });
        let (status, _, answer) = open(&app, &token, typed, &[]).await?;
        let verified = json!({ "_miscData": { "email": email } });
        assert_eq!((status, answer), (StatusCode::OK, verified));
        assert!(app.account(email).await?.is_email_verified);
        assert!(takes_the_chosen_password(&app, email).await?);
        assert_eq!(told_verified(&app, email).await?, 1);
        // The link works until it expires, and says no more than that the address is verified.
        let (status, _, answer) = open(&app, &token, json!({}), &[]).await?;
        let verified = json!({ "_miscData": { "email": email } });
        assert_eq!((status, answer), (StatusCode::OK, verified));
    }
    Ok(())
}

/// Who does not know the password goes on without it: the address is theirs, and the password is
/// nobody's any more.
async fn without_the_password_the_address_is_verified_and_the_password_goes() -> TestResult {
    for (app, email) in servers().await? {
        sign_up(&app, email, &[]).await?;
        let token = mailed(&app, email).await?;
        let given = json!({ "withoutPassword": true });
        let (status, _, answer) = open(&app, &token, given, &[]).await?;
        let verified = json!({ "email": email, "passwordRemoved": true });
        let expected = (StatusCode::OK, json!({ "_miscData": verified }));
        assert_eq!((status, answer), expected);
        let now = app.account(email).await?;
        assert!(now.is_email_verified && now.is_password_generated);
        assert!(!takes_the_chosen_password(&app, email).await?);
        assert_eq!(told_verified(&app, email).await?, 1);
        // The link works until it expires, and says no more than that the address is verified.
        let (status, _, answer) = open(&app, &token, json!({}), &[]).await?;
        let verified = json!({ "_miscData": { "email": email } });
        assert_eq!((status, answer), (StatusCode::OK, verified));
    }
    Ok(())
}

/// The browser that signed up keeps what shows it until the address is verified, so the link's one
/// click is enough there. Only our own page gets it kept: another site can send a sign-up from
/// somebody's browser too, with a password that it chose. Every address is answered alike.
async fn one_click_is_enough_in_the_browser_that_signed_up() -> TestResult {
    let own = format!("https://{HOST}");
    for (app, email) in servers().await? {
        let ours = [
            (header::HOST, HOST),
            (header::ORIGIN, own.as_str()),
            (HeaderName::from_static("sec-fetch-site"), "same-origin"),
        ];
        let (_, headers) = sign_up(&app, email, &ours).await?;
        let token = mailed(&app, email).await?;
        let (_, taken) = sign_up(&app, email, &ours).await?;
        for answer in [&headers, &taken] {
            let set = set_cookies(answer);
            let [cookie] = set.as_slice() else {
                return Err(format!("not one cookie: {set:?}").into());
            };
            let attributes = [
                "; Path=/identity/verify-email",
                "; Max-Age=86400",
                "; HttpOnly",
                "; Secure",
                "; SameSite=Strict",
            ];
            assert!(attributes.iter().all(|a| cookie.contains(a)), "{cookie}");
        }
        let (status, headers, answer) = open(&app, &token, json!({}), &kept(&headers)).await?;
        let verified = json!({ "_miscData": { "email": email } });
        assert_eq!((status, answer), (StatusCode::OK, verified));
        assert!(app.account(email).await?.is_email_verified);
        assert!(takes_the_chosen_password(&app, email).await?);
        // It has done what it was kept for.
        assert!(kept(&headers).is_empty() && set_cookies(&headers).len() == 1);

        for (n, foreign) in [
            (header::ORIGIN, "https://elsewhere.example.net"),
            (HeaderName::from_static("sec-fetch-site"), "cross-site"),
        ]
        .into_iter()
        .enumerate()
        {
            let email = format!("foreign{n}.{email}");
            let (answer, headers) = sign_up(&app, &email, &[foreign]).await?;
            assert_eq!(answer["_miscData"]["emailVerificationRequired"], true);
            assert!(set_cookies(&headers).is_empty(), "{headers:?}");
            let token = mailed(&app, &email).await?;
            let (status, _, answer) = open(&app, &token, json!({}), &[]).await?;
            assert_eq!((status, answer), asks_for_the_password(&email));
        }
    }
    Ok(())
}

/// What another sign-up left in the browser says nothing about who chose this password: Ada's own
/// with the address a stranger had signed up already, one with another address, one that is over,
/// or something made up.
async fn another_sign_up_does_not_show_who_chose_the_password() -> TestResult {
    for (app, email) in servers().await? {
        let (_, strangers) = sign_up(&app, email, &[]).await?;
        let token = mailed(&app, email).await?;
        let (_, hers) = sign_up(&app, email, &[]).await?;
        let (_, another) = sign_up(&app, &format!("another.{email}"), &[]).await?;
        app.outbox().await?;
        let account = app.account(email).await?.id;
        let day_ago = Utc::now() - Duration::days(1);
        let new = SignUpAttemptKind::NewAccount;
        let over = attempt(&app, &account, email, new, day_ago, &[]).await?;
        let in_cookie = |token: &str| vec![format!("user-sign-up={token}")];
        let strangers = kept(&strangers);
        let strangers = strangers.first().and_then(|cookie| cookie.split_once('='));
        let made_up = match strangers {
            Some((_, token)) => forged(token)?,
            None => String::new(),
        };
        for cookies in [
            kept(&hers),
            kept(&another),
            in_cookie(&over),
            in_cookie(&made_up),
            in_cookie("made-up"),
        ] {
            let (status, _, answer) = open(&app, &token, json!({}), &cookies).await?;
            let asked = asks_for_the_password(email);
            assert_eq!((status, answer), asked, "{cookies:?}");
            assert!(!app.account(email).await?.is_email_verified);
        }
    }
    Ok(())
}

/// A password that nobody else can have chosen asks for nothing: one that OneUptime made up, one
/// that somebody has signed in with before, or none.
async fn the_link_is_enough_where_the_password_is_nobody_elses() -> TestResult {
    let app = App::cloud()?;
    for (email, is_generated, is_used, has_one) in [
        ("generated@example.com", true, false, true),
        ("used@example.com", false, true, true),
        ("none@example.com", false, false, false),
    ] {
        let mut account = user(email, &chosen())?;
        account.is_email_verified = false;
        account.is_password_generated = is_generated;
        if !has_one {
            (account.password_hash, account.password_salt) = (String::new(), None);
        }
        let account = app.store.upsert_user(account).await?;
        if is_used {
            let session = app.store.create_session(&account.id, true, None, None);
            let session = session.await?;
            app.store.revoke_session(&session.id, None, None).await?;
        }
        let token = link_to(&app, &account, email).await?;
        // Going on without the password takes none away that is its owner's.
        let given = json!({ "withoutPassword": is_used });
        let (status, _, answer) = open(&app, &token, given, &[]).await?;
        let verified = json!({ "_miscData": { "email": email } });
        assert_eq!((status, answer), (StatusCode::OK, verified));
        let now = app.account(email).await?;
        assert!(now.is_email_verified, "{email}");
        assert_eq!(now.password_hash, account.password_hash, "{email}");
    }
    Ok(())
}

/// The token of a live link that confirms `email` for `account`.
async fn link_to(app: &App, account: &UserRecord, email: &str) -> Fallible<String> {
    let token = Uuid::new_v4().to_string();
    let link = EmailVerificationTokenRecord {
        token: token.clone(),
        user_id: account.id.clone(),
        email: email.to_string(),
        expires_at: Utc::now() + Duration::hours(1),
        created_at: Utc::now(),
    };
    app.store.save_email_verification_token(link).await?;
    Ok(token)
}

/// Whoever reads the mailbox has no more guesses at the password than at the sign-in: both count
/// together. A dead link is still told that it is one, and the way without the password is open.
async fn guesses_at_the_password_are_counted_with_the_sign_ins() -> TestResult {
    let config = IdentityRateLimitConfig::default();
    let login = config.buckets.get(&IdentityRateLimitBucket::Login);
    let most = login.ok_or("no limit")?.per_account_limit;
    let app = App::cloud()?;
    sign_up(&app, ADA, &[]).await?;
    let token = mailed(&app, ADA).await?;
    for nth in 0..most {
        let wrong = json!({ "password": format!("Not-The-One-Chosen-{nth}") });
        let (status, _, answer) = open(&app, &token, wrong, &[]).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{nth}: {answer}");
    }
    let right = json!({ "password": chosen() });
    let (status, headers, answer) = open(&app, &token, right, &[]).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert!(headers.contains_key(header::RETRY_AFTER), "{headers:?}");
    let sign_in = json!({ "data": { "email": ADA, "password": chosen() } });
    let (status, _, answer) = post(&app, "login", &[], &sign_in).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");

    let dead = Uuid::new_v4().to_string();
    let (status, _, answer) = open(&app, &dead, json!({}), &[]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let without = json!({ "withoutPassword": true });
    let (status, _, answer) = open(&app, &token, without, &[]).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(app.account(ADA).await?.is_password_generated);
    Ok(())
}

/// Somebody can ask for another person's address on an account of their own, whose password they
/// know: that person's click on the link gives them the account with the address. So it takes a
/// browser that is signed in to the account, by its access token or the one that renews it.
async fn a_new_address_is_confirmed_where_the_account_is_signed_in() -> TestResult {
    const VICTIM: &str = "victim@example.com";
    let app = App::cloud()?;
    let account = app.store.upsert_user(user(ADA, &chosen())?).await?;
    let grace = app
        .store
        .upsert_user(user("grace@example.com", &chosen())?)
        .await?;
    let signed_in = |email: &'static str| {
        let app = &app;
        async move {
            let login = json!({ "data": { "email": email, "password": chosen() } });
            let (status, headers, answer) = post(app, "login", &[], &login).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            Fallible::Ok(kept(&headers))
        }
    };
    let only = |cookies: &[String], name: &str| {
        let named = cookies.iter().filter(|cookie| cookie.starts_with(name));
        named.cloned().collect::<Vec<_>>()
    };

    app.store
        .set_user_pending_email_change(&account.id, Some(VICTIM))
        .await?;
    let token = link_to(&app, &account, VICTIM).await?;
    let graces = signed_in("grace@example.com").await?;
    let ended = signed_in(ADA).await?;
    for session in app.store.list_user_sessions(&account.id).await? {
        app.store.revoke_session(&session.id, None, None).await?;
    }
    let hers = signed_in(ADA).await?;
    let asked = json!({ "email": VICTIM, "signInRequired": true });
    for cookies in [
        vec![],
        graces.clone(),
        only(&graces, "user-refresh-token="),
        ended.clone(),
        only(&ended, "user-refresh-token="),
    ] {
        let (status, _, answer) = open(&app, &token, json!({}), &cookies).await?;
        let expected = (StatusCode::OK, json!({ "_miscData": asked }));
        assert_eq!((status, answer), expected, "{cookies:?}");
        assert!(app.store.find_user_by_email(VICTIM).await?.is_none());
    }

    let moved = |to: &str| json!({ "_miscData": { "email": to, "emailChanged": true } });
    let access = only(&hers, "user-token=");
    assert_eq!(access.len(), 1, "{hers:?}");
    let (status, _, answer) = open(&app, &token, json!({}), &access).await?;
    assert_eq!((status, answer), (StatusCode::OK, moved(VICTIM)));
    assert_eq!(app.account(VICTIM).await?.id, account.id);

    // Once the access token has run out, the one that renews it still shows whose browser it is.
    app.store
        .set_user_pending_email_change(&grace.id, Some(ADA))
        .await?;
    let token = link_to(&app, &grace, ADA).await?;
    let renews = only(&graces, "user-refresh-token=");
    assert_eq!(renews.len(), 1, "{graces:?}");
    let (status, _, answer) = open(&app, &token, json!({}), &renews).await?;
    assert_eq!((status, answer), (StatusCode::OK, moved(ADA)));
    assert_eq!(app.account(ADA).await?.id, grace.id);
    Ok(())
}

ou_auth::twin_tests!(
    the_link_alone_turns_on_no_password_somebody_else_may_have_chosen,
    whoever_knows_the_password_keeps_it,
    without_the_password_the_address_is_verified_and_the_password_goes,
    one_click_is_enough_in_the_browser_that_signed_up,
    another_sign_up_does_not_show_who_chose_the_password,
    the_link_is_enough_where_the_password_is_nobody_elses,
    guesses_at_the_password_are_counted_with_the_sign_ins,
    a_new_address_is_confirmed_where_the_account_is_signed_in,
);
