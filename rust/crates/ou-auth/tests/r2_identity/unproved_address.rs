//! An account made on a server that could not email it a link: its address counts as verified
//! although nobody proved it, so whoever made it may be a stranger who typed somebody else's
//! address. Once the owner of the address signs in in a way that proves it, the account is theirs
//! alone: the password, the sessions and whatever else a stranger added to sign in with are gone.
//! Whoever made the account themselves is told how to go on.

use crate::common::{sends_email, user, App, TestResult, HOST, PROJECT, SECRET};
use crate::first_account::{self, setup_token};
use crate::oidc_checks::Fallible;
use crate::proved_address::{chosen, is_signed_in, Server, Way, PROOFS};
use crate::provider_pages::Providers;
use crate::sso_links_and_sign_up_invitation::unclaimed_user;
use crate::verification_link::kept;
use axum::http::{HeaderMap, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::{AccountMailKind, NewPassword};
use ou_auth::crypto_tokens::{
    generate_backup_codes, generate_totp_code, generate_totp_secret, totp_otp_url, PasswordHash,
    SIGN_IN_AUTHENTICATOR_APP_NAME,
};
use ou_auth::invitation_sso_sign_in::mint_registration_token;
use ou_auth::passkeys::StoredWebAuthnCredential;
use ou_auth::router::{GlobalAuthSettings, IdentityStore, TotpAuthenticatorRecord, UserRecord};
use ou_auth::testing::SET_MEANWHILE;
use serde_json::json;
use uuid::Uuid;

/// The title of the page that says what went.
pub const PAGE: &str = "Your sign-in settings were removed.";

/// A self-hosted server that cannot send email and has its admin.
pub async fn server() -> Fallible<Server> {
    let server = Server::new()?;
    let admin = user("admin@example.com", &chosen())?;
    server.app().store.upsert_user(admin).await?;
    Ok(server)
}

/// The refresh token of the session that an answer with `headers` signs a browser in with.
pub fn session_of(headers: &HeaderMap) -> Fallible<String> {
    let cookies = kept(headers);
    let token = cookies
        .iter()
        .find_map(|cookie| cookie.strip_prefix("user-refresh-token="));
    Ok(token.ok_or("no refresh token")?.to_string())
}

/// Signs `email` up with [`chosen`], which signs whoever does it in at once: the account, and the
/// refresh token of that session.
pub async fn sign_up(app: &App, email: &str) -> Fallible<(UserRecord, String)> {
    let form = json!({
        "data": { "name": "Ada Lovelace", "email": email, "password": chosen() },
        "miscDataProps": {},
    });
    let (status, headers, answer) = app.post("/api/identity/signup", form).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers), "{headers:?}");
    let token = session_of(&headers)?;
    assert!(goes_on(app, &token).await?);
    Ok((app.account(email).await?, token))
}

/// Adds a passkey, an authenticator app and a backup code to `account`, and connects an MCP
/// client to it: the app's ID and secret.
pub async fn add_ways_in(app: &App, account: &UserRecord) -> Fallible<(String, String)> {
    let passkey = StoredWebAuthnCredential {
        id: Uuid::new_v4().to_string(),
        user_id: account.id.clone(),
        name: "Laptop".to_string(),
        credential_id: format!("cred-{}", Uuid::new_v4()),
        public_key_cose_b64: STANDARD.encode(b"a key"),
        counter: 0,
        transports: vec!["internal".to_string()],
        is_passkey: Some(true),
    };
    app.store.save_webauthn_credential(passkey).await?;
    let (id, secret) = (Uuid::new_v4().to_string(), generate_totp_secret());
    let authenticator = TotpAuthenticatorRecord {
        id: id.clone(),
        user_id: account.id.clone(),
        name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
        secret: secret.clone(),
        otp_url: totp_otp_url(&secret, &account.email),
        is_verified: true,
    };
    app.store.save_totp_authenticator(authenticator).await?;
    let (_, code) = generate_backup_codes(&account.id, SECRET).swap_remove(0);
    app.store.add_backup_codes(&account.id, &[code]).await?;
    connect_a_client(app, account).await?;
    Ok((id, secret))
}

/// Connects an MCP client to `account`, without single sign-on. Only PostgreSQL keeps those.
pub async fn connect_a_client(app: &App, account: &UserRecord) -> TestResult {
    if let Some(postgres) = app.store.postgres() {
        sqlx::query(
            r#"INSERT INTO "McpOAuthGrant" ("projectId", "userId", "name", "clientId", "scope", "resource", "expiresAt", "version")
               VALUES ($1::uuid, $2::uuid, 'Assistant', 'client', 'write', 'https://oneuptime.example.com/mcp', now() + interval '1 year', 1)"#,
        )
        .bind(PROJECT)
        .bind(&account.id)
        .execute(postgres.pool())
        .await?;
    }
    Ok(())
}

/// Turns two-factor authentication of the account at `email` on.
pub async fn turn_on_two_factor(app: &App, email: &str) -> TestResult {
    let read = app.account(email).await?;
    let changed = UserRecord {
        enable_two_factor_auth: true,
        ..read.clone()
    };
    app.store.update_user(&read, &changed).await?;
    Ok(())
}

/// How many passkeys, authenticator apps, backup codes and connected MCP clients `account` has.
/// The clients only PostgreSQL keeps: in memory they count as the passkeys do.
pub async fn ways_in(app: &App, account: &UserRecord) -> Fallible<[usize; 4]> {
    let passkeys = app.store.list_webauthn_credentials(&account.id);
    let passkeys = passkeys.await?.len();
    let clients = match app.store.postgres() {
        Some(postgres) => {
            let clients: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM "McpOAuthGrant" WHERE "userId" = $1::uuid"#,
            )
            .bind(&account.id)
            .fetch_one(postgres.pool())
            .await?;
            usize::try_from(clients)?
        }
        None => passkeys,
    };
    let apps = app.store.list_totp_authenticators(&account.id).await?;
    let codes = app.store.count_unused_backup_codes(&account.id).await?;
    Ok([passkeys, apps.len(), codes, clients])
}

/// Whether the session that `refresh_token` renews goes on.
pub async fn goes_on(app: &App, refresh_token: &str) -> Fallible<bool> {
    let live = app.store.find_live_session_by_refresh_token(refresh_token);
    Ok(live.await?.is_some())
}

/// Gives the account at `email` a password of its owner's, as its settings do.
pub async fn sets_a_password(app: &App, email: &str) -> Fallible<String> {
    let password = ["Set", "By", "The", "Owner", "8"].join("-");
    let read = app.account(email).await?;
    let salt = PasswordHash::generate_salt();
    let changed = UserRecord {
        password_hash: PasswordHash::hash(&password, &salt, SECRET)?,
        password_salt: Some(salt),
        is_password_generated: false,
        ..read.clone()
    };
    app.store.update_user(&read, &changed).await?;
    Ok(password)
}

pub async fn signs_in_with(app: &App, email: &str, password: &str) -> Fallible<bool> {
    let login = json!({ "data": { "email": email, "password": password } });
    let (status, headers, _) = app.post("/api/identity/login", login).await?;
    Ok(status == StatusCode::OK && is_signed_in(&headers))
}

/// Whom an email told what went from their account.
pub async fn told(app: &App) -> Fallible<Vec<String>> {
    let sent = app.outbox().await?.into_iter();
    Ok(sent
        .filter(|mail| mail.subject == "Your OneUptime sign-in settings were removed")
        .map(|mail| mail.to)
        .collect())
}

/// Whether that email told `email` this of a `new_password`.
pub async fn is_told_of(app: &App, email: &str, new_password: NewPassword) -> Fallible<bool> {
    let kind = AccountMailKind::SignInSettingsRemoved { new_password };
    let sent = app.outbox().await?;
    Ok(sent
        .iter()
        .any(|mail| mail.to == email && mail.kind == kind))
}

/// A stranger signs up with somebody's address and uses the account. That person's first sign-in
/// in any way that proves the address leaves nothing of the stranger's that opens it. A browser
/// shows them once what happened, as no email could tell them; what they set up from then on
/// stays.
async fn the_owners_first_sign_in_ends_what_a_stranger_set_up() -> TestResult {
    let server = server().await?;
    let app = server.app();
    for way in PROOFS {
        let email = way.address("ada");
        let (account, strangers) = sign_up(app, &email).await?;
        add_ways_in(app, &account).await?;
        assert_eq!(ways_in(app, &account).await?, [1; 4]);
        assert!(server.takes_the_chosen_password(&email).await?);

        // Only a server whose email was set up since sends anybody a link.
        let is_link = way == Way::EmailedLink;
        if is_link {
            sends_email(app);
        }
        let token = server.link(&email).await?;
        let (status, headers, page) = server.answer(way, &email, &token).await?;
        assert!(is_signed_in(&headers), "{way:?}: {status} {page}");
        assert_eq!(status, StatusCode::OK, "{way:?}");
        if !is_link {
            assert!(page.contains(PAGE) && page.contains(&email), "{page}");
            let settings =
                format!(r#"href="https://{HOST}/dashboard/user-profile/password-management""#);
            assert!(page.contains(&settings), "{page}");
            // Which are left, so that nobody misses a page who is on call.
            assert!(
                page.contains("User Settings &gt; Notification Methods"),
                "{page}"
            );
        }
        assert!(!goes_on(app, &strangers).await?, "{way:?}");
        assert!(!server.takes_the_chosen_password(&email).await?, "{way:?}");
        assert_eq!(ways_in(app, &account).await?, [0; 4], "{way:?}");
        let now = app.account(&email).await?;
        assert!(now.is_email_verified && now.is_password_generated);
        assert_eq!(app.store.list_user_sessions(&account.id).await?.len(), 1);

        let password = sets_a_password(app, &email).await?;
        add_ways_in(app, &account).await?;
        let token = server.link(&email).await?;
        let (status, headers, page) = server.answer(way, &email, &token).await?;
        assert!(is_signed_in(&headers), "{way:?}: {status} {page}");
        let plain = if is_link {
            StatusCode::OK
        } else {
            StatusCode::FOUND
        };
        assert_eq!(status, plain, "{way:?}: {page}");
        assert_eq!(ways_in(app, &account).await?, [1; 4], "{way:?}");
        assert!(signs_in_with(app, &email, &password).await?, "{way:?}");
    }
    Ok(())
}

/// With two-factor authentication on, a sign-in that stands for its second step ends it with the
/// rest. Google and Microsoft do not stand for it, and a link asks for it: whoever reads the
/// mailbox does not get past somebody's second step.
async fn two_factor_authentication_goes_only_with_a_sign_in_that_stands_for_it() -> TestResult {
    let server = server().await?;
    let app = server.app();
    sends_email(app);
    for way in PROOFS {
        app.store.set_server_email_config(None);
        let email = way.address("grace");
        let (account, strangers) = sign_up(app, &email).await?;
        add_ways_in(app, &account).await?;
        turn_on_two_factor(app, &email).await?;
        sends_email(app);
        let token = server.link(&email).await?;
        let (status, headers, answer) = server.answer(way, &email, &token).await?;
        let now = app.account(&email).await?;
        let is_sso = way == Way::TheServersSso;
        assert_eq!(is_signed_in(&headers), is_sso, "{way:?}: {status} {answer}");
        assert_eq!(now.enable_two_factor_auth, !is_sso, "{way:?}");
        assert_eq!(now.is_password_generated, is_sso, "{way:?}");
        assert_eq!(goes_on(app, &strangers).await?, !is_sso, "{way:?}");
        let left = if is_sso { [0; 4] } else { [1; 4] };
        assert_eq!(ways_in(app, &account).await?, left, "{way:?}");
    }
    Ok(())
}

/// Once the server can send email, an email tells them instead, and the browser goes on to the
/// dashboard.
async fn whoever_an_email_reaches_goes_straight_on() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let mut expected = Vec::new();
    for way in [Way::Google, Way::Microsoft, Way::TheServersSso] {
        app.store.set_server_email_config(None);
        let email = way.address("emailed");
        sign_up(app, &email).await?;
        sends_email(app);
        let (status, headers, page) = server.answer(way, &email, "").await?;
        assert!(is_signed_in(&headers), "{way:?}: {page}");
        assert_eq!(status, StatusCode::FOUND, "{way:?}: {page}");
        assert!(is_told_of(app, &email, NewPassword::IfWanted).await?);
        expected.push(email);
        assert_eq!(told(app).await?, expected);
    }
    Ok(())
}

/// Where it cannot be told whether an email can be sent, as with a secret that nobody can read any
/// more, the page says it as well.
async fn where_email_is_in_doubt_they_read_the_page_too() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let email = Way::TheServersSso.address("doubtful");
    sign_up(app, &email).await?;
    sends_email(app);
    app.store.simulate_server_email_config_outage(true);
    let signed_in = server.answer(Way::TheServersSso, &email, "");
    let (status, headers, page) = signed_in.await?;
    assert!(is_signed_in(&headers), "{status} {page}");
    assert!(page.contains(PAGE), "{status} {page}");
    assert_eq!(told(app).await?, [email]);
    Ok(())
}

/// A new password by an emailed link proves the address too: whatever else the stranger added
/// goes with the password, which an email says, and what the owner has from then on stays when
/// they sign in another way. Two-factor authentication stays, and what goes with it.
async fn a_new_password_by_an_emailed_link_ends_what_a_stranger_added() -> TestResult {
    let server = server().await?;
    let app = server.app();
    for (name, has_two_factor) in [("plain", false), ("guarded", true)] {
        app.store.set_server_email_config(None);
        let email = Way::TheServersSso.address(name);
        let (account, strangers) = sign_up(app, &email).await?;
        add_ways_in(app, &account).await?;
        if has_two_factor {
            turn_on_two_factor(app, &email).await?;
        }
        sends_email(app);
        let token = Uuid::new_v4().to_string();
        let mut asked = app.account(&email).await?;
        asked.reset_password_token = Some(hash_link_token(&token, SECRET));
        asked.reset_password_expires_at = Some(Utc::now() + Duration::minutes(15));
        app.store.upsert_user(asked).await?;
        let hers = ["Chosen", "After", "The", "Link", "5"].join("-");
        let reset = json!({ "data": { "resetPasswordToken": token, "password": hers } });
        let (status, _, answer) = app.post("/api/identity/reset-password", reset).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(!goes_on(app, &strangers).await?);
        let now = app.account(&email).await?;
        assert_eq!(now.enable_two_factor_auth, has_two_factor);
        let left = if has_two_factor { [1; 4] } else { [0; 4] };
        assert_eq!(ways_in(app, &account).await?, left, "{email}");
        let is_told = is_told_of(app, &email, NewPassword::JustSet).await?;
        assert_eq!(is_told, !has_two_factor, "{email}");

        let signed_in = server.answer(Way::TheServersSso, &email, "");
        let (_, headers, page) = signed_in.await?;
        assert!(is_signed_in(&headers), "{page}");
        // Past somebody's second step the link had proved nothing, so this is the first proof.
        assert_eq!(signs_in_with(app, &email, &hers).await?, !has_two_factor);
        assert_eq!(ways_in(app, &account).await?, [0; 4]);
    }
    Ok(())
}

/// Nor does whoever was invited keep what somebody else added to the account made for them: the
/// own provider of a project can have signed anybody in to it. Setting its first password through
/// the invitation ends that, and an email says so.
async fn an_invited_persons_first_password_ends_what_a_stranger_added() -> TestResult {
    let server = server().await?;
    let app = server.app();
    sends_email(app);
    let invited = app
        .store
        .upsert_user(unclaimed_user("grace@example.com"))
        .await?;
    let email = invited.email.clone();
    let (_, headers, page) = server.answer(Way::AProjectsSso, &email, "").await?;
    assert!(is_signed_in(&headers), "{page}");
    let strangers = session_of(&headers)?;
    add_ways_in(app, &invited).await?;

    let token = mint_registration_token(app.store.as_ref(), &invited.id, &email).await?;
    let form = json!({
        "data": { "name": "Grace Hopper", "email": email, "password": chosen() },
        "miscDataProps": { "registrationToken": token },
    });
    let (status, headers, answer) = app.post("/api/identity/signup", form).await?;
    assert!(is_signed_in(&headers), "{status} {answer}");
    assert!(!goes_on(app, &strangers).await?);
    assert!(goes_on(app, &session_of(&headers)?).await?);
    assert_eq!(ways_in(app, &invited).await?, [0; 4]);
    assert!(signs_in_with(app, &email, &chosen()).await?);
    assert!(is_told_of(app, &email, NewPassword::JustSet).await?);
    Ok(())
}

/// Whoever passes the account's own second step after the link made the account: nothing of it
/// goes, then or when they sign in another way later.
async fn whoever_passes_the_second_step_too_keeps_everything() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let email = Way::TheServersSso.address("owner");
    let (account, hers) = sign_up(app, &email).await?;
    let (authenticator, secret) = add_ways_in(app, &account).await?;
    turn_on_two_factor(app, &email).await?;
    sends_email(app);
    let token = server.link(&email).await?;
    let now = u64::try_from(Utc::now().timestamp())?;
    let step = json!({ "data": {
        "magicLinkToken": token,
        "code": generate_totp_code(&secret, now)?,
        "twoFactorAuthId": authenticator,
    } });
    let (status, headers, answer) = app.post("/api/identity/verify-totp-auth", step).await?;
    assert!(is_signed_in(&headers), "{status} {answer}");
    for _ in 0..2 {
        let kept = app.account(&email).await?;
        assert!(kept.enable_two_factor_auth && !kept.is_password_generated);
        assert_eq!(ways_in(app, &account).await?, [1; 4]);
        assert!(goes_on(app, &hers).await?);
        let signed_in = server.answer(Way::TheServersSso, &email, "");
        let (status, _, page) = signed_in.await?;
        assert_eq!(status, StatusCode::FOUND, "{page}");
    }
    assert_eq!(told(app).await?, Vec::<String>::new());
    Ok(())
}

/// The first account, made with the server's setup token, and one that a provider made are
/// nobody else's: they keep what their owners set up.
async fn accounts_that_no_stranger_can_have_made_keep_everything() -> TestResult {
    let providers = Providers::new()?;
    let app = &providers.app;
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some(setup_token()),
        ..GlobalAuthSettings::default()
    });
    let way = Way::TheServersSso;
    let (first, made) = (way.address("first"), way.address("made"));
    let form = first_account::sign_up(&first, json!({ "setupToken": setup_token() }));
    let (status, headers, answer) = app.post("/api/identity/signup", form).await?;
    assert!(is_signed_in(&headers), "{status} {answer}");
    assert!(app.account(&first).await?.is_master_admin);
    let server = Server::with(providers)?;
    let app = server.app();
    let (_, headers, page) = server.answer(way, &made, "").await?;
    assert!(is_signed_in(&headers), "{page}");
    for email in [&first, &made] {
        let password = sets_a_password(app, email).await?;
        let account = app.account(email).await?;
        add_ways_in(app, &account).await?;
        let session = app.store.create_session(&account.id, true, None, None);
        let session = session.await?;
        let (status, headers, page) = server.answer(way, email, "").await?;
        assert!(is_signed_in(&headers), "{email}: {status} {page}");
        assert_eq!(status, StatusCode::FOUND, "{email}: {page}");
        assert!(goes_on(app, &session.refresh_token).await?, "{email}");
        assert_eq!(ways_in(app, &account).await?, [1; 4], "{email}");
        let kept = app.account(email).await?;
        assert_eq!(kept.password_hash, account.password_hash, "{email}");
        assert!(signs_in_with(app, email, &password).await?, "{email}");
    }
    Ok(())
}

/// Two sign-ins of the owner's at once, from a phone and a computer: one of them ends what was
/// there, neither ends the other, and one says so.
async fn two_first_sign_ins_at_once_both_go_on() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let way = Way::TheServersSso;
    let email = way.address("ada");
    let (account, strangers) = sign_up(app, &email).await?;
    let (one, other) = tokio::join!(
        server.answer(way, &email, ""),
        server.answer(way, &email, ""),
    );
    let (one, other) = (one?, other?);
    assert!(is_signed_in(&one.1) && is_signed_in(&other.1));
    let pages = [&one.2, &other.2].map(|page| page.contains(PAGE));
    assert_eq!(pages.iter().filter(|is_told| **is_told).count(), 1);
    let sessions = app.store.list_user_sessions(&account.id).await?;
    assert_eq!(sessions.len(), 2);
    assert!(!goes_on(app, &strangers).await?);
    assert!(!server.takes_the_chosen_password(&email).await?);
    Ok(())
}

/// A link that is opened while another first sign-in of the owner's ends what was there signs them
/// in all the same: that the password went is no new password somebody set.
async fn a_link_goes_on_beside_another_first_sign_in() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let email = Way::EmailedLink.address("ada");
    let (account, strangers) = sign_up(app, &email).await?;
    let link = Uuid::new_v4().to_string();
    let changed = UserRecord {
        magic_link_token: Some(hash_link_token(&link, SECRET)),
        magic_link_expires_at: Some(Utc::now() + Duration::minutes(15)),
        ..account.clone()
    };
    app.store.update_user(&account, &changed).await?;
    app.store.prove_an_address_first();
    let (status, headers, page) = server.answer(Way::EmailedLink, &email, &link).await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(is_signed_in(&headers), "{page}");
    assert_eq!(app.account(&email).await?.password_hash, SET_MEANWHILE);
    assert!(goes_on(app, &session_of(&headers)?).await?);
    assert!(!goes_on(app, &strangers).await?);
    Ok(())
}

/// While the account cannot be written, the sign-in fails and nothing of it has gone.
async fn a_proof_that_cannot_be_written_signs_nobody_in() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let way = Way::TheServersSso;
    let email = way.address("ada");
    let (account, strangers) = sign_up(app, &email).await?;
    add_ways_in(app, &account).await?;
    app.store.simulate_account_store_outage(true);
    let answer = server.answer(way, &email, "").await;
    app.store.simulate_account_store_outage(false);
    let (status, headers, page) = answer?;
    assert!(
        !is_signed_in(&headers) && status.is_server_error(),
        "{page}"
    );
    assert!(goes_on(app, &strangers).await?);
    assert_eq!(ways_in(app, &account).await?, [1; 4]);
    assert!(server.takes_the_chosen_password(&email).await?);
    let (_, headers, page) = server.answer(way, &email, "").await?;
    assert!(is_signed_in(&headers) && page.contains(PAGE), "{page}");
    Ok(())
}

ou_auth::twin_tests!(
    the_owners_first_sign_in_ends_what_a_stranger_set_up,
    two_factor_authentication_goes_only_with_a_sign_in_that_stands_for_it,
    whoever_an_email_reaches_goes_straight_on,
    where_email_is_in_doubt_they_read_the_page_too,
    a_new_password_by_an_emailed_link_ends_what_a_stranger_added,
    an_invited_persons_first_password_ends_what_a_stranger_added,
    whoever_passes_the_second_step_too_keeps_everything,
    accounts_that_no_stranger_can_have_made_keep_everything,
    two_first_sign_ins_at_once_both_go_on,
    a_link_goes_on_beside_another_first_sign_in,
    a_proof_that_cannot_be_written_signs_nobody_in,
);
