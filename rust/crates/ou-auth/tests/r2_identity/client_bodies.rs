//! The bodies today's clients send (#13895), read as Node reads them.
//!
//! The accounts app, the dashboard and a status page post a `ModelForm`:
//! `BasicForm` makes a `HashedString` of every password field, and
//! `JSONFunctions.serialize` writes it as `{"_type": "HashedString", "value":
//! …}`. The bodies below marked "as Node writes it" are what running those
//! two functions on each form gave. The mobile app writes its own
//! (`MobileApp/src/api/auth.ts`, `credentialPayload`): the address as an
//! `Email` and the password as a `HashedString`. A public dashboard's or a
//! form's sign-in page sends plain text, and its routes read text alone.

use crate::common::{user, App, TestResult, HOST, SECRET};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::account_mail::AccountMailKind;
use ou_auth::crypto_tokens::{
    generate_backup_codes, generate_totp_code, generate_totp_secret, totp_otp_url, PasswordHash,
    SIGN_IN_AUTHENTICATOR_APP_NAME,
};
use ou_auth::router::{
    EmailVerificationTokenRecord, IdentityStore, PrivateResourceConfig, PrivateResourceKind,
    PrivateUserRecord, TotpAuthenticatorRecord,
};
use ou_auth::server_sending::ServerEmailConfig;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const ADA: &str = "ada@example.com";
const STATUS_PAGE: &str = "3c1d2e4f-5a6b-4c7d-8e9f-0a1b2c3d4e5f";
const DASHBOARD: &str = "9b4d8e0f-1a2c-4d3e-8f5a-6b7c8d9e0f1a";
const FORM: &str = "7e2f9a1b-3c4d-4e5f-8a6b-7c8d9e0f1a2b";
const TOKEN: &str = "0f8e2c3a-4b5d-4e6f-8a7b-9c0d1e2f3a4b";

/// The password the accounts here have, made at run time.
fn password() -> String {
    ["Correct", "Horse", "Battery", "1"].join("-")
}

/// `value` as a `HashedString`.
fn hashed(value: &str) -> Value {
    json!({ "_type": "HashedString", "value": value })
}

/// The mobile app's `credentialPayload(email, password)`.
fn mobile_credentials(email: &str, password: &str) -> Value {
    json!({
        "email": { "_type": "Email", "value": email },
        "password": { "_type": "HashedString", "value": password },
    })
}

fn message(text: &str) -> Value {
    json!({ "message": text })
}

/// Whether `body` is a signed-in answer: Node's, the access token in its
/// `_miscData`.
fn is_signed_in(body: &Value) -> bool {
    body["_miscData"]["accessToken"]
        .as_str()
        .is_some_and(|token| !token.is_empty())
}

async fn every_client_signs_in_with_what_it_sends() -> TestResult {
    let app = App::new()?;
    let password = password();
    app.store.upsert_user(user(ADA, &password)?).await?;
    let bodies = [
        // The accounts app's sign-in page, as Node writes it.
        json!({ "data": { "email": ADA, "password": hashed(&password) }, "miscDataProps": {} }),
        // The mobile app's `login`.
        json!({ "data": mobile_credentials(ADA, &password) }),
        // An API client's plain text.
        json!({ "data": { "email": ADA, "password": password } }),
    ];
    for body in bodies {
        let (status, _, answer) = app.post("/api/identity/login", body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{body}: {answer}");
        assert!(is_signed_in(&answer), "{answer}");
    }
    Ok(())
}

async fn a_password_is_read_as_it_was_typed() -> TestResult {
    let app = App::new()?;
    let spaced = format!(" {} ", password());
    app.store.upsert_user(user(ADA, &spaced)?).await?;
    let login = |password: &str| json!({ "data": { "email": ADA, "password": hashed(password) } });

    let (status, _, answer) = app.post("/api/identity/login", login(&spaced)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, _, answer) = app.post("/api/identity/login", login(&password())).await?;
    let refused = message("Email or password does not match.");
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));

    // Spaces alone are no password.
    let (status, _, answer) = app.post("/api/identity/login", login("   ")).await?;
    let required = message("Password is required.");
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, required));
    Ok(())
}

async fn a_field_holds_text_or_its_own_type_and_nothing_else() -> TestResult {
    let app = App::new()?;
    let password = password();
    app.store.upsert_user(user(ADA, &password)?).await?;
    let wrong_type = json!({ "_type": "Email", "value": password });
    let no_text = json!({ "_type": "HashedString", "value": 42 });
    for field in [wrong_type, no_text, json!(42), json!([password])] {
        let body = json!({ "data": { "email": ADA, "password": field } });
        let (status, _, answer) = app.post("/api/identity/login", body).await?;
        let required = message("Password is required.");
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, required));
    }
    let body =
        json!({ "data": { "email": { "_type": "Name", "value": ADA }, "password": password } });
    let (status, _, answer) = app.post("/api/identity/login", body).await?;
    let required = message("Email is required.");
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, required));
    Ok(())
}

async fn sign_up_reads_the_registration_form() -> TestResult {
    let app = App::new()?;
    let password = password();
    // The accounts app's registration page, as Node writes it.
    let web = json!({
        "data": { "name": "Ada Lovelace", "email": ADA, "password": hashed(&password) },
        "miscDataProps": {},
    });
    let (status, _, answer) = app.post("/api/identity/signup", web).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let account = app.account(ADA).await?;
    assert_eq!(account.name, "Ada Lovelace");
    let matched = PasswordHash::verify_with_rotation(
        &password,
        &account.password_hash,
        account.password_salt.as_deref(),
        SECRET,
        None,
    )?;
    assert!(matched.matched);

    // Every field typed, as `User.toJSON` writes a user.
    let typed = json!({
        "data": {
            "name": { "_type": "Name", "value": "Grace Hopper" },
            "email": { "_type": "Email", "value": "grace@example.com" },
            "password": hashed(&password),
        },
    });
    let (status, _, answer) = app.post("/api/identity/signup", typed).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.account("grace@example.com").await?.name, "Grace Hopper");
    Ok(())
}

async fn reset_and_sign_in_links_are_asked_for_and_used_with_typed_fields() -> TestResult {
    let app = App::new()?;
    // A server that can send email: one that cannot refuses every link.
    app.store.set_server_email_config(Some(ServerEmailConfig {
        email_server_type: Some("Custom SMTP".to_string()),
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_port: Some(587),
        smtp_from_email: Some("noreply@example.com".to_string()),
        smtp_from_name: Some("OneUptime".to_string()),
        ..Default::default()
    }));
    app.store.upsert_user(user(ADA, &password())?).await?;

    // The mobile app's `requestPasswordReset`.
    let forgot = json!({ "data": { "email": { "_type": "Email", "value": ADA } } });
    let (status, _, answer) = app.post("/api/identity/forgot-password", forgot).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::ForgotPassword);
    let link = sent[0].link.as_deref().ok_or("no link")?;
    let token = link.rsplit('/').next().ok_or("no token")?;

    // The accounts app's reset page, as Node writes it.
    let new_password = format!("{}-2", password());
    let reset = json!({
        "data": { "password": hashed(&new_password), "resetPasswordToken": token },
        "miscDataProps": {},
    });
    let (status, _, answer) = app.post("/api/identity/reset-password", reset).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let login = json!({ "data": mobile_credentials(ADA, &new_password) });
    let (status, _, answer) = app.post("/api/identity/login", login).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let magic = json!({ "data": { "email": { "_type": "Email", "value": ADA } } });
    let (status, _, answer) = app.post("/api/identity/send-magic-link", magic).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1].kind, AccountMailKind::MagicLink);
    assert_eq!(sent[1].to, ADA);

    let links = json!({ "data": { "email": { "_type": "Email", "value": ADA } } });
    let (status, _, _) = app
        .post("/api/identity/send-sso-sign-in-links", links)
        .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

async fn the_verification_page_sends_its_token_as_an_object_id() -> TestResult {
    let app = App::new()?;
    let mut account = user(ADA, &password())?;
    account.is_email_verified = false;
    let link = EmailVerificationTokenRecord {
        token: TOKEN.to_string(),
        user_id: account.id.clone(),
        email: ADA.to_string(),
        expires_at: Utc::now() + Duration::hours(1),
        created_at: Utc::now(),
    };
    app.store.upsert_user(account).await?;
    app.store.save_email_verification_token(link).await?;

    // The accounts app's verification page, as Node writes it.
    let verify = json!({
        "data": { "token": { "_type": "ObjectID", "value": TOKEN } },
        "miscDataProps": {},
    });
    let (status, _, answer) = app.post("/api/identity/verify-email", verify).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(app.account(ADA).await?.is_email_verified);
    Ok(())
}

/// A private user of `kind`'s `resource_id`, at `ADA`, with `password`.
async fn seed_private_user(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    password: &str,
) -> TestResult {
    app.store.seed_private_resource(PrivateResourceConfig {
        kind,
        resource_id: resource_id.to_string(),
        project_id: resource_id.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://private.example.com".to_string(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
    let salt = PasswordHash::generate_salt();
    app.store
        .upsert_private_user(PrivateUserRecord {
            id: uuid::Uuid::new_v4().to_string(),
            kind,
            resource_id: resource_id.to_string(),
            project_id: resource_id.to_string(),
            email: ADA.to_string(),
            password_hash: PasswordHash::hash(password, &salt, SECRET)?,
            password_salt: Some(salt),
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    Ok(())
}

async fn a_status_page_reads_what_its_sign_in_pages_send() -> TestResult {
    let app = App::new()?;
    let password = password();
    let kind = PrivateResourceKind::StatusPage;
    seed_private_user(&app, kind, STATUS_PAGE, &password).await?;
    let page = json!({ "_type": "ObjectID", "value": STATUS_PAGE });

    // The status page's sign-in page, as Node writes it.
    let login = |password: &str| {
        json!({
            "data": { "statusPageId": page, "email": ADA, "password": hashed(password) },
            "miscDataProps": {},
        })
    };
    let (status, _, answer) = app.post("/status-page/login", login(&password)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["_miscData"]["token"].is_string(), "{answer}");

    // Its forgot-password page, as Node writes it.
    let forgot = json!({ "data": { "statusPageId": page, "email": ADA }, "miscDataProps": {} });
    let (status, _, answer) = app.post("/status-page/forgot-password", forgot).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // A page's reader is sent one mail, the page's own.
    let sent = app.extended_outbox().await?;
    let link = sent.last().and_then(|mail| mail.link.as_deref());
    let token = link
        .and_then(|link| link.strip_prefix("https://private.example.com/reset-password/"))
        .ok_or("no reset link")?;

    // Its reset page, as Node writes it.
    let new_password = format!("{password}-2");
    let reset = json!({
        "data": {
            "statusPageId": page,
            "password": hashed(&new_password),
            "resetPasswordToken": token,
        },
        "miscDataProps": {},
    });
    let (status, _, answer) = app.post("/status-page/reset-password", reset).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, _, answer) = app.post("/status-page/login", login(&new_password)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let magic =
        json!({ "data": { "statusPageId": page, "email": { "_type": "Email", "value": ADA } } });
    let (status, _, answer) = app.post("/status-page/send-magic-link", magic).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let sent = app.extended_outbox().await?;
    let link = sent.last().and_then(|mail| mail.link.as_deref());
    assert!(link.is_some_and(|link| link.contains("/magic-link-login/")));
    Ok(())
}

async fn a_dashboard_or_form_sign_in_reads_text_alone() -> TestResult {
    let app = App::new()?;
    let spaced = format!("{} ", password());
    let resources = [
        (PrivateResourceKind::Dashboard, "dashboard", DASHBOARD),
        (PrivateResourceKind::Form, "form", FORM),
    ];
    for (kind, path, id) in resources {
        seed_private_user(&app, kind, id, &spaced).await?;
        let login = format!("/api/{path}/private-user/login/{id}");
        // Its sign-in page's body (`PublicDashboard/src/Utils/SignIn.ts`,
        // `Accounts/src/Utils/FormSignIn.ts`): the password as typed.
        let body = json!({ "data": { "email": ADA, "password": spaced } });
        let (status, _, answer) = app.post(&login, body).await?;
        assert_eq!(status, StatusCode::OK, "{login}: {answer}");

        // Node's `readText`: anything but text is no credential.
        let typed = json!({ "data": mobile_credentials(ADA, &spaced) });
        let (status, _, answer) = app.post(&login, typed).await?;
        let required = message("Email is required.");
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, required),
            "{login}"
        );
        let typed = json!({ "data": { "email": ADA, "password": hashed(&spaced) } });
        let (status, _, answer) = app.post(&login, typed).await?;
        let required = message("Password is required.");
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, required),
            "{login}"
        );

        // Whoever mistyped reads what to do next, and not whether the address is known.
        let what_to_do = message("That email and password do not match. Try again, or use Forgot password to choose a new password.");
        for email in [ADA, "nobody@example.com"] {
            let wrong = json!({ "data": { "email": email, "password": "not the password" } });
            let (status, _, answer) = app.post(&login, wrong).await?;
            assert_eq!(
                (status, &answer),
                (StatusCode::BAD_REQUEST, &what_to_do),
                "{login}"
            );
        }
    }
    Ok(())
}

/// The account at `email`, whose second step is the authenticator app
/// `secret`: that app's ID.
async fn seed_two_factor_account(
    app: &App,
    email: &str,
    secret: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut account = user(email, &password())?;
    account.enable_two_factor_auth = true;
    let account = app.store.upsert_user(account).await?;
    let authenticator = TotpAuthenticatorRecord {
        id: uuid::Uuid::new_v4().to_string(),
        user_id: account.id,
        name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
        secret: secret.to_string(),
        otp_url: totp_otp_url(secret, email),
        is_verified: true,
    };
    let id = authenticator.id.clone();
    app.store.save_totp_authenticator(authenticator).await?;
    Ok(id)
}

async fn second_steps_read_their_codes_by_the_names_the_clients_send() -> TestResult {
    let app = App::new()?;
    let password = password();
    let now = u64::try_from(Utc::now().timestamp())?;
    let grace = "grace@example.com";

    // The accounts app's authenticator step: the sign-in form's values
    // (`User.toJSON`, as Node writes it) and the code.
    let secret = generate_totp_secret();
    let authenticator = seed_two_factor_account(&app, ADA, &secret).await?;
    let web = json!({ "data": {
        "email": ADA,
        "password": hashed(&password),
        "code": generate_totp_code(&secret, now)?,
        "twoFactorAuthId": authenticator,
    } });
    let (status, _, answer) = app.post("/api/identity/verify-totp-auth", web).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&answer), "{answer}");

    // The mobile app's `verifyTotpAuth`.
    let secret = generate_totp_secret();
    let authenticator = seed_two_factor_account(&app, grace, &secret).await?;
    let mut mobile = mobile_credentials(grace, &password);
    mobile["code"] = json!(generate_totp_code(&secret, now)?);
    mobile["twoFactorAuthId"] = json!(authenticator);
    let (status, _, answer) = app
        .post("/api/identity/verify-totp-auth", json!({ "data": mobile }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // The accounts app's and the mobile app's recovery code steps.
    let account = app.account(ADA).await?;
    let codes = generate_backup_codes(&account.id, SECRET);
    let hashes: Vec<String> = codes.iter().map(|(_, hash)| hash.clone()).collect();
    app.store.add_backup_codes(&account.id, &hashes).await?;
    let web = json!({ "data": { "email": ADA, "password": hashed(&password), "backupCode": codes[0].0 } });
    let (status, _, answer) = app.post("/api/identity/verify-backup-code", web).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let mut mobile = mobile_credentials(ADA, &password);
    mobile["backupCode"] = json!(codes[1].0);
    let (status, _, answer) = app
        .post(
            "/api/identity/verify-backup-code",
            json!({ "data": mobile }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

async fn an_enrolment_reads_its_code_by_the_name_the_clients_send() -> TestResult {
    let app = App::new()?;
    let password = password();
    let secret = generate_totp_secret();
    // An account that must have a second step and has none yet.
    let mut account = user(ADA, &password)?;
    account.enable_two_factor_auth = true;
    let account = app.store.upsert_user(account).await?;
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: TOKEN.to_string(),
            user_id: account.id.clone(),
            name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
            secret: secret.clone(),
            otp_url: totp_otp_url(&secret, ADA),
            is_verified: false,
        })
        .await?;

    // The mobile app's `verifyTotpEnrolment`.
    let now = u64::try_from(Utc::now().timestamp())?;
    let mut mobile = mobile_credentials(ADA, &password);
    mobile["code"] = json!(generate_totp_code(&secret, now)?);
    mobile["twoFactorAuthId"] = json!(TOKEN);
    let (status, _, answer) = app
        .post(
            "/api/identity/verify-totp-enrolment",
            json!({ "data": mobile }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let enrolled = app.store.list_totp_authenticators(&account.id).await?;
    assert!(
        enrolled.iter().any(|a| a.is_verified && a.secret == secret),
        "{enrolled:?}"
    );
    Ok(())
}

/// A security key, as the browser hands what it answers to the page.
pub struct SecurityKey {
    key: EcdsaKeyPair,
    id: Vec<u8>,
}

impl SecurityKey {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &SystemRandom::new()).map_err(|_| "key")?;
        let key = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref()).map_err(|_| "key")?;
        Ok(Self {
            key,
            id: b"client-bodies-key".to_vec(),
        })
    }

    /// Authenticator data for OneUptime's host: `flags`, `counter`, and the
    /// key itself when `attested`.
    fn auth_data(&self, flags: u8, counter: u32, attested: bool) -> Vec<u8> {
        let mut data = Sha256::digest(HOST.as_bytes()).to_vec();
        data.push(flags);
        data.extend(counter.to_be_bytes());
        if attested {
            let point = self.key.public_key().as_ref();
            data.extend([0u8; 16]);
            data.extend(
                u16::try_from(self.id.len())
                    .unwrap_or_default()
                    .to_be_bytes(),
            );
            data.extend(&self.id);
            data.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
            data.extend(point.iter().skip(1).take(32));
            data.extend([0x22, 0x58, 0x20]);
            data.extend(point.iter().skip(33));
        }
        data
    }

    /// `WebAuthn.register`'s answer to options holding `challenge`, as the
    /// browser posts it: a `none` attestation, as the options ask for.
    pub fn register(&self, challenge: &str) -> Value {
        self.registration(0x41, challenge)
    }

    /// The same of a passkey, whose device checked who holds it.
    pub fn register_passkey(&self, challenge: &str) -> Value {
        self.registration(0x45, challenge)
    }

    fn registration(&self, flags: u8, challenge: &str) -> Value {
        let id = URL_SAFE_NO_PAD.encode(&self.id);
        let client_data = json!({
            "type": "webauthn.create",
            "challenge": challenge,
            "origin": format!("https://{HOST}"),
        });
        let auth_data = self.auth_data(flags, 0, true);
        let mut object = vec![0xa3, 0x63];
        object.extend(b"fmt");
        object.push(0x64);
        object.extend(b"none");
        object.push(0x67);
        object.extend(b"attStmt");
        object.push(0xa0);
        object.push(0x68);
        object.extend(b"authData");
        object.extend([0x58, u8::try_from(auth_data.len()).unwrap_or_default()]);
        object.extend(auth_data);
        json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "authenticatorAttachment": "cross-platform",
            "clientExtensionResults": {},
            "response": {
                "attestationObject": URL_SAFE_NO_PAD.encode(object),
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data.to_string()),
                "transports": ["usb"],
            },
        })
    }

    /// `WebAuthn.authenticate`'s answer to options holding `challenge`, as
    /// the browser posts it.
    fn authenticate(&self, challenge: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let id = URL_SAFE_NO_PAD.encode(&self.id);
        let client_data = json!({
            "type": "webauthn.get",
            "challenge": challenge,
            "origin": format!("https://{HOST}"),
        })
        .to_string();
        let auth_data = self.auth_data(0x01, 1, false);
        let mut signed = auth_data.clone();
        signed.extend(Sha256::digest(client_data.as_bytes()));
        let signature = self
            .key
            .sign(&SystemRandom::new(), &signed)
            .map_err(|_| "sign")?;
        Ok(json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "authenticatorAttachment": "cross-platform",
            "clientExtensionResults": {},
            "response": {
                "authenticatorData": URL_SAFE_NO_PAD.encode(auth_data),
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
                "signature": URL_SAFE_NO_PAD.encode(signature.as_ref()),
                "userHandle": null,
            },
        }))
    }
}

async fn a_security_key_is_set_up_and_signs_in_with_what_the_browser_answers() -> TestResult {
    let app = App::new()?;
    let password = password();
    // An account that must have a second step and has none yet.
    let mut account = user(ADA, &password)?;
    account.enable_two_factor_auth = true;
    app.store.upsert_user(account).await?;
    let key = SecurityKey::new()?;
    // The accounts app's second steps: the sign-in form's values
    // (`User.toJSON`, as Node writes it) and the key's answer.
    let step = |credential: Option<Value>| {
        let mut data = json!({ "email": ADA, "password": hashed(&password) });
        if let Some(credential) = credential {
            data["credential"] = credential;
        }
        json!({ "data": data })
    };

    let options = "/api/identity/security-key-enrolment-options";
    let (status, _, answer) = app.post(options, step(None)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let challenge = answer["options"]["challenge"].as_str().ok_or("challenge")?;
    let enrol = step(Some(key.register(challenge)));
    let (status, _, answer) = app
        .post("/api/identity/verify-security-key-enrolment", enrol)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&answer), "{answer}");

    let options = "/api/identity/security-key-sign-in-options";
    let (status, _, answer) = app.post(options, step(None)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let challenge = answer["options"]["challenge"].as_str().ok_or("challenge")?;
    let sign_in = step(Some(key.authenticate(challenge)?));
    let (status, _, answer) = app
        .post("/api/identity/verify-webauthn-auth", sign_in)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&answer), "{answer}");
    Ok(())
}

ou_auth::twin_tests!(
    every_client_signs_in_with_what_it_sends,
    a_password_is_read_as_it_was_typed,
    a_field_holds_text_or_its_own_type_and_nothing_else,
    sign_up_reads_the_registration_form,
    reset_and_sign_in_links_are_asked_for_and_used_with_typed_fields,
    the_verification_page_sends_its_token_as_an_object_id,
    a_status_page_reads_what_its_sign_in_pages_send,
    a_dashboard_or_form_sign_in_reads_text_alone,
    second_steps_read_their_codes_by_the_names_the_clients_send,
    an_enrolment_reads_its_code_by_the_name_the_clients_send,
    a_security_key_is_set_up_and_signs_in_with_what_the_browser_answers,
);
