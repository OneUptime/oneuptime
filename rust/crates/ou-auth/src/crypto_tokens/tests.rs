use super::cookies::*;
use super::totp_and_guards::*;
use super::*;
use chrono::TimeZone;
use uuid::Uuid;

/// The address Node's `TotpAuth.generateUri` gave for this secret and
/// email (OTPAuth's `TOTP.toString()`, run with ts-jest).
#[test]
fn otp_urls_are_the_ones_node_writes() {
    assert_eq!(
        totp_otp_url("JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP", "ada+test@example.com"),
        "otpauth://totp/OneUptime:ada%2Btest%40example.com?issuer=OneUptime&secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&algorithm=SHA1&digits=6&period=30"
    );
    // `TotpAuth.generateSecret()`: twenty bytes, in base32.
    assert_eq!(generate_totp_secret().len(), 32);
}

#[test]
fn token_signing_key_uses_operator_secret_or_bootstraps_installation_key(
) -> Result<(), Box<dyn std::error::Error>> {
    let op = TokenSigningKey::from_encryption_secret(Some("my-strong-operator-secret-xyz"));
    assert!(op.is_encryption_secret_used());
    assert!(!op.is_installation_key_loaded());
    assert_eq!(op.active_key(), "my-strong-operator-secret-xyz");
    let _ = format!("{op:?}");

    // Placeholders & unset never sign with the placeholder string.
    for placeholder in [
        None,
        Some(""),
        Some("   "),
        Some("secret"),
        Some("please-change-this-to-random-value"),
    ] {
        let mut key = TokenSigningKey::from_encryption_secret(placeholder);
        assert!(!key.is_encryption_secret_used());
        assert!(TokenSigningKey::is_well_formed_installation_key(
            key.active_key()
        ));
        assert_ne!(key.active_key(), "secret");
        assert_ne!(key.active_key(), "please-change-this-to-random-value");

        let inst = TokenSigningKey::generate_installation_key();
        assert!(TokenSigningKey::is_well_formed_installation_key(&inst));
        key.use_installation_key(&inst)?;
        assert!(key.is_installation_key_loaded());
        assert_eq!(key.active_key(), inst);

        // Reject malformed installation keys
        assert!(key.use_installation_key("too-short").is_err());
        assert!(key.use_installation_key("Z".repeat(64)).is_err());
    }

    // derive_key matches ou_crypto::derive_purpose_key
    let derived = op.derive_key("project-sso-confirmation");
    assert_eq!(
        derived,
        ou_crypto::derive_purpose_key("my-strong-operator-secret-xyz", "project-sso-confirmation")
    );
    Ok(())
}

#[test]
fn password_hash_scrypt_legacy_rotation_and_anti_enumeration(
) -> Result<(), Box<dyn std::error::Error>> {
    let salt = PasswordHash::generate_salt();
    assert_eq!(salt.len(), 64);

    let cur = "current-encryption-secret-123";
    let prev = "previous-encryption-secret-456";

    let hashed = PasswordHash::hash("CorrectHorseBatteryStaple!", &salt, cur)?;
    assert!(hashed.starts_with(PASSWORD_HASH_CURRENT_PREFIX));
    assert!(!PasswordHash::needs_upgrade(&hashed));
    assert!(!PasswordHash::needs_upgrade(""));

    let parsed = PasswordHash::parse(&hashed).ok_or("parse scrypt")?;
    assert_eq!((parsed.n, parsed.r, parsed.p), (16_384, 8, 1));
    assert!(PasswordHash::parse("scrypt$N=2097152,r=8,p=1$dead").is_none()); // > 2^20
    assert!(PasswordHash::parse("scrypt$N=16384,r=33,p=1$dead").is_none()); // r > 32
    assert!(PasswordHash::parse("scrypt$N=16384,r=8,p=17$dead").is_none()); // p > 16

    // Direct verify & wrong password
    assert!(PasswordHash::verify(
        "CorrectHorseBatteryStaple!",
        &hashed,
        Some(&salt),
        cur
    )?);
    assert!(!PasswordHash::verify("wrong", &hashed, Some(&salt), cur)?);
    assert!(!PasswordHash::verify("", &hashed, Some(&salt), cur)?);
    assert!(!PasswordHash::verify("pw", "", Some(&salt), cur)?);

    // Rotation fallback from ENCRYPTION_SECRET_PREVIOUS
    let old_hashed = PasswordHash::hash("CorrectHorseBatteryStaple!", &salt, prev)?;
    let out = PasswordHash::verify_with_rotation(
        "CorrectHorseBatteryStaple!",
        &old_hashed,
        Some(&salt),
        cur,
        Some(prev),
    )?;
    assert!(out.matched);
    assert!(out.matched_previous_secret);
    assert!(out.needs_upgrade);

    let cur_out = PasswordHash::verify_with_rotation(
        "CorrectHorseBatteryStaple!",
        &hashed,
        Some(&salt),
        cur,
        Some(prev),
    )?;
    assert!(cur_out.matched);
    assert!(!cur_out.matched_previous_secret);
    assert!(!cur_out.needs_upgrade);

    let miss = PasswordHash::verify_with_rotation("wrong", &hashed, Some(&salt), cur, Some(prev))?;
    assert!(!miss.matched);

    // Legacy salted SHA-256 and bare SHA-256
    let v2 = PasswordHash::legacy_hash_v2("legacy-pass", cur, &salt);
    assert!(PasswordHash::needs_upgrade(&v2));
    assert!(PasswordHash::verify("legacy-pass", &v2, Some(&salt), cur)?);

    let bare = PasswordHash::legacy_hash_bare("legacy-pass", cur);
    assert!(PasswordHash::verify(
        "legacy-pass",
        &bare,
        Some(&salt),
        cur
    )?);
    assert!(PasswordHash::verify("legacy-pass", &bare, None, cur)?);

    // Constant-time equal & spend_verification_time
    assert!(PasswordHash::timing_safe_equal("abc", "abc"));
    assert!(!PasswordHash::timing_safe_equal("abc", "abd"));
    PasswordHash::spend_verification_time("", cur, Some(prev))?;
    PasswordHash::spend_verification_time("nonexistent-user-pw", cur, Some(prev))?;
    Ok(())
}

#[test]
fn jwt_purpose_enforcement_and_rolling_upgrade_tolerance() -> Result<(), Box<dyn std::error::Error>>
{
    let key = TokenSigningKey::from_encryption_secret(Some("jwt-test-secret-01"));
    let now = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("now")?;
    let user_id = Uuid::new_v4().to_string();
    let session_id = Uuid::new_v4().to_string();
    let project_id = Uuid::new_v4().to_string();
    let status_page_id = Uuid::new_v4().to_string();
    let dashboard_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let provider_id = Uuid::new_v4().to_string();

    // 1. UserSession token cannot be used as SsoSignIn, StatusPageSession, SignOut, etc.
    let user_tok = JsonWebToken::sign_user_login_token(
        &key,
        &UserSessionClaims {
            user_id: user_id.clone(),
            email: "alice@example.com".to_string(),
            name: "Alice".to_string(),
            timezone: Some("UTC".to_string()),
            is_master_admin: false,
            is_global_login: true,
            session_id: session_id.clone(),
            signed_in_at: Some(now.timestamp_millis()),
            last_active_at: Some(now.timestamp_millis()),
        },
        900,
        Some(now),
    )?;
    let decoded: UserSessionClaims = JsonWebToken::decode_typed(
        &key,
        &user_tok,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )?;
    assert_eq!(decoded.user_id, user_id);
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &user_tok,
        JsonWebTokenPurpose::SsoSignIn,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_err());
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &user_tok,
        JsonWebTokenPurpose::UserSessionSignOut,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_err());

    // Expired token rejected normally, accepted with accept_expired = true
    let after_exp = now + chrono::Duration::seconds(901);
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &user_tok,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(after_exp),
        },
    )
    .is_err());
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &user_tok,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: true,
            now: Some(after_exp),
        },
    )
    .is_ok());

    // 2. All other purposes round-trip & reject cross-purpose confusion
    let sign_out_tok = JsonWebToken::sign_session_sign_out_token(
        &key,
        &SessionSignOutClaims {
            user_id: user_id.clone(),
            session_id: session_id.clone(),
        },
        3600,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &sign_out_tok,
        JsonWebTokenPurpose::UserSessionSignOut,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &sign_out_tok,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_err());

    let sso_tok = JsonWebToken::sign_sso_token(
        &key,
        &SsoSignInClaims {
            user_id: user_id.clone(),
            project_id: Some(project_id.clone()),
            name: "Alice".to_string(),
            email: "alice@example.com".to_string(),
            is_master_admin: false,
            is_general_login: false,
            sso_provider_id: Some(provider_id.clone()),
            sso_provider_type: Some("ProjectSSO".to_string()),
        },
        None,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &sso_tok,
        JsonWebTokenPurpose::SsoSignIn,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &sso_tok,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_err());

    let sp_tok = JsonWebToken::sign_status_page_session_token(
        &key,
        &StatusPageSessionClaims {
            user_id: user_id.clone(),
            email: "reader@example.com".to_string(),
            status_page_id: status_page_id.clone(),
            session_id: session_id.clone(),
        },
        600,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &sp_tok,
        JsonWebTokenPurpose::StatusPageSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());

    let sp_so = JsonWebToken::sign_status_page_sign_out_token(
        &key,
        &StatusPageSignOutClaims {
            status_page_id: status_page_id.clone(),
            user_id: user_id.clone(),
            session_id: session_id.clone(),
        },
        3600,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &sp_so,
        JsonWebTokenPurpose::StatusPageSessionSignOut,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());

    let dash_tok = JsonWebToken::sign_dashboard_private_user_token(
        &key,
        &DashboardPrivateUserSessionClaims {
            dashboard_id: dashboard_id.clone(),
            user_id: user_id.clone(),
            session_id: session_id.clone(),
        },
        JsonWebTokenPurpose::DashboardPrivateUserSession,
        900,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &dash_tok,
        JsonWebTokenPurpose::DashboardPrivateUserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());
    assert!(JsonWebToken::sign_dashboard_private_user_token(
        &key,
        &DashboardPrivateUserSessionClaims {
            dashboard_id,
            user_id: user_id.clone(),
            session_id: session_id.clone(),
        },
        JsonWebTokenPurpose::UserSession,
        900,
        Some(now),
    )
    .is_err());

    let form_tok = JsonWebToken::sign_form_private_user_token(
        &key,
        &FormPrivateUserSessionClaims {
            form_id: form_id.clone(),
            user_id: user_id.clone(),
            session_id: session_id.clone(),
        },
        JsonWebTokenPurpose::FormPrivateUserSession,
        900,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &form_tok,
        JsonWebTokenPurpose::FormPrivateUserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());
    assert!(JsonWebToken::sign_form_private_user_token(
        &key,
        &FormPrivateUserSessionClaims {
            form_id,
            user_id: user_id.clone(),
            session_id: session_id.clone(),
        },
        JsonWebTokenPurpose::Reseller,
        900,
        Some(now),
    )
    .is_err());

    let reseller_tok = JsonWebToken::sign_reseller_token(
        &key,
        &ResellerClaims {
            reseller_id: "reseller-1".to_string(),
        },
        3600,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &reseller_tok,
        JsonWebTokenPurpose::Reseller,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());

    let confirm_tok = JsonWebToken::sign_project_sso_confirmation_token(
        &key,
        &ProjectSsoConfirmationClaims {
            email: "new@example.com".to_string(),
            name: Some("New User".to_string()),
            kind: "saml".to_string(),
            project_id: project_id.clone(),
            provider_id: provider_id.clone(),
        },
        24 * 3600,
        Some(now),
    )?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &confirm_tok,
        JsonWebTokenPurpose::ProjectSsoConfirmation,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());

    // 3. Narrow legacy rolling-upgrade tolerance (no purpose claim)
    let mut legacy_user = Map::new();
    legacy_user.insert("userId".to_string(), Value::String(user_id.clone()));
    legacy_user.insert("sessionId".to_string(), Value::String(session_id.clone()));
    let legacy_user_15m =
        JsonWebToken::sign_json_payload(&key, legacy_user.clone(), 900, Some(now))?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &legacy_user_15m,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());
    // >15m legacy user token rejected!
    let legacy_user_30d =
        JsonWebToken::sign_json_payload(&key, legacy_user, 30 * 86400, Some(now))?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &legacy_user_30d,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_err());

    // Legacy SSO token accepted only with valid ssoProviderType
    let mut legacy_sso = Map::new();
    legacy_sso.insert("userId".to_string(), Value::String(user_id.clone()));
    legacy_sso.insert(
        "ssoProviderType".to_string(),
        Value::String("GlobalSSO".to_string()),
    );
    let legacy_sso_tok = JsonWebToken::sign_json_payload(&key, legacy_sso, 86400, Some(now))?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &legacy_sso_tok,
        JsonWebTokenPurpose::SsoSignIn,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());

    // Legacy StatusPageSession token accepted when naming statusPageId & sessionId
    let mut legacy_sp = Map::new();
    legacy_sp.insert("statusPageId".to_string(), Value::String(status_page_id));
    legacy_sp.insert("sessionId".to_string(), Value::String(session_id));
    let legacy_sp_tok = JsonWebToken::sign_json_payload(&key, legacy_sp, 900, Some(now))?;
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &legacy_sp_tok,
        JsonWebTokenPurpose::StatusPageSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_ok());

    // nbf in the future rejected
    let mut future_nbf = Map::new();
    future_nbf.insert("nbf".to_string(), Value::from(now.timestamp() + 60));
    let nbf_tok = JsonWebToken::sign_json_payload(&key, future_nbf, 600, Some(now))?;
    assert!(JsonWebToken::decode_json_payload(
        &key,
        &nbf_tok,
        DecodeOptions {
            accept_expired: false,
            now: Some(now),
        },
    )
    .is_err());

    Ok(())
}

#[test]
fn cookies_credential_guard_master_admin_2fa_and_totp() -> Result<(), Box<dyn std::error::Error>> {
    // Cookies
    let cookies = build_user_session_cookies(&UserSessionCookieInput {
        user_id: "u1",
        email: "a@b.com",
        name: "Alice Smith",
        timezone: Some("America/New_York"),
        is_master_admin: true,
        profile_pic_id: Some("pic-1"),
        access_token: "tok.a.b",
        access_token_ttl_seconds: 900,
        refresh_token: "ref123",
        refresh_token_ttl_seconds: 86400,
        sign_out_token: "so.a.b",
        protocol: HttpProtocol::Https,
    });
    let sign_out_hdr = cookies
        .iter()
        .find(|c| c.name == cookie_names::USER_SIGN_OUT)
        .ok_or("missing sign-out cookie")?
        .to_header_value();
    assert!(sign_out_hdr.contains("HttpOnly"));
    assert!(sign_out_hdr.contains("SameSite=Strict"));
    assert!(sign_out_hdr.contains("Path=/identity/logout"));
    assert!(sign_out_hdr.contains("Secure"));

    let name_hdr = cookies
        .iter()
        .find(|c| c.name == cookie_names::USER_NAME)
        .ok_or("missing user-name")?
        .to_header_value();
    assert!(name_hdr.contains("Alice%20Smith"));

    let removed = build_status_page_sign_out_removal("sp1", HttpProtocol::Http);
    let removed = removed.map(|c| (c.name.clone(), c.path.clone(), c.to_header_value()));
    for ((name, path, header), expected) in removed.iter().zip([
        ("user-sign-out-sp1", "/status-page-identity-api/logout/sp1"),
        ("status-page-master-password-sp1", "/"),
    ]) {
        assert_eq!((name.as_str(), path.as_str()), expected);
        assert!(
            header.contains("1970") && !header.contains("Secure"),
            "{header}"
        );
    }

    let sso = build_project_sso_cookie("p1", "jwt", 3600, HttpProtocol::Https);
    assert!(sso.to_header_value().starts_with("sso-p1=jwt;"));
    let gsso = build_global_sso_cookie("gjwt", 3600, HttpProtocol::Https);
    assert!(gsso.to_header_value().starts_with("global-sso-token=gjwt;"));

    let sp_cookies =
        build_status_page_session_cookies("sp1", "a", "r", "s", 900, 3600, HttpProtocol::Https);
    assert_eq!(sp_cookies.len(), 3);
    assert_eq!(sp_cookies[0].name, "user-token-sp1");
    assert_eq!(sp_cookies[2].path, "/status-page-identity-api/logout/sp1");

    let dash_cookies =
        build_dashboard_private_user_cookies("d1", "a", "r", "s", 900, 3600, HttpProtocol::Https);
    assert_eq!(dash_cookies[0].name, "dashboard-private-user-token-d1");
    assert_eq!(dash_cookies[0].path, "/public-dashboard-api");
    assert_eq!(
        dash_cookies[2].path,
        "/public-dashboard-api/private-user/logout/d1"
    );

    let form_cookies =
        build_form_private_user_cookies("f1", "a", "r", "s", 900, 3600, HttpProtocol::Https);
    assert_eq!(form_cookies[0].name, "form-private-user-token-f1");
    assert_eq!(form_cookies[0].path, "/api/form");
    assert_eq!(form_cookies[2].path, "/api/form/private-user/logout/f1");

    assert_eq!(
        cookie_names::status_page_master_password_cookie("sp1"),
        "status-page-master-password-sp1"
    );
    assert_eq!(
        cookie_names::dashboard_master_password_cookie("d1"),
        "dashboard-master-password-d1"
    );

    let parsed = parse_cookie_header("user-token=abc; user-id=u1; empty=");
    assert_eq!(parsed.get("user-token").map(String::as_str), Some("abc"));
    assert_eq!(parsed.get("user-id").map(String::as_str), Some("u1"));

    // SameSite=None forces Secure even on HTTP
    let none_cookie = BuiltCookie::new("x", "y", HttpProtocol::Http).same_site(SameSite::None);
    assert!(none_cookie
        .to_header_value()
        .contains("Secure; SameSite=None"));

    // CredentialGuard
    assert!(!CredentialGuard::is_present_str(None));
    assert!(!CredentialGuard::is_present_str(Some("")));
    assert!(!CredentialGuard::is_present_str(Some("   \t\n")));
    assert!(!CredentialGuard::is_present_str(Some("abc\0def")));
    assert!(CredentialGuard::is_present_str(Some("token-1")));
    assert!(!CredentialGuard::is_present_value(None));
    assert!(!CredentialGuard::is_present_value(Some(&Value::Null)));
    assert!(!CredentialGuard::is_present_value(Some(&Value::String(
        "  ".to_string()
    ))));
    assert!(CredentialGuard::is_present_value(Some(&Value::Bool(true))));
    assert!(CredentialGuard::assert_present(None, "Email", None).is_err());
    assert_eq!(
        CredentialGuard::assert_present(Some("  ok  "), "Email", None)?,
        "ok"
    );
    let a = Some("val".to_string());
    let b: Option<String> = None;
    assert!(
        CredentialGuard::assert_all_present(&[(&a, "A", None), (&b, "B", Some("Custom B"))])
            .is_err()
    );

    // A token is good from its nbf until its exp; acceptExpired takes an
    // expired one, and a token with neither is good at any time.
    let at = |seconds: i64| DecodeOptions {
        accept_expired: false,
        now: Utc.timestamp_opt(seconds, 0).single(),
    };
    let times = |key: &str| {
        let mut claims = Map::new();
        claims.insert(key.to_string(), Value::from(100));
        claims
    };
    assert!(JsonWebToken::check_time_claims(&times("nbf"), at(50)).is_err());
    assert!(JsonWebToken::check_time_claims(&times("nbf"), at(150)).is_ok());
    assert!(JsonWebToken::check_time_claims(&times("exp"), at(150)).is_err());
    assert!(JsonWebToken::check_time_claims(&times("exp"), at(50)).is_ok());
    let expired_taken = DecodeOptions {
        accept_expired: true,
        ..at(150)
    };
    assert!(JsonWebToken::check_time_claims(&times("exp"), expired_taken).is_ok());
    assert!(JsonWebToken::check_time_claims(&Map::new(), at(0)).is_ok());

    // Claims are signed only from an object.
    assert!(claim_map_of(Ok(serde_json::json!({ "userId": "u" }))).is_ok());
    assert!(matches!(
        claim_map_of(Ok(Value::Null)),
        Err(AuthError::Internal(_))
    ));

    // MasterAdminTwoFactorRequirement (fail-closed!): the server's switch is
    // read only for a covered master admin, and an outage reading it refuses.
    fn outage() -> Result<bool, AuthError> {
        Err(AuthError::ServiceUnavailable(
            "config unavailable".to_string(),
        ))
    }
    let account = |is_master_admin, enable_two_factor_auth, is_password_generated| {
        TwoFactorRequirementAccount {
            is_master_admin,
            enable_two_factor_auth,
            is_password_generated,
        }
    };
    let regular_user = account(false, false, false);
    let sso_admin = account(true, false, true);
    let own_2fa_user = account(false, true, false);
    let covered_admin = account(true, false, false);
    use MasterAdminTwoFactorRequirement as Requirement;
    let with_outage = |a| Requirement::is_required_of(a, outage);
    assert!(!Requirement::is_covered(sso_admin));
    assert!(!with_outage(regular_user)?);
    assert!(!with_outage(sso_admin)?);
    assert!(with_outage(own_2fa_user)?);
    assert!(with_outage(covered_admin).is_err());
    assert!(Requirement::is_required_of(covered_admin, || Ok(true))?);
    assert!(!Requirement::is_required_of(covered_admin, || Ok(false))?);

    // TOTP & Backup codes
    let secret = generate_totp_secret();
    let code = generate_totp_code(&secret, 1_700_000_000)?;
    assert_eq!(code.len(), 6);
    let step = Some(1_700_000_000 / 30);
    assert_eq!(totp_code_step(&secret, &code, 1_700_000_000), step);
    assert_eq!(totp_code_step(&secret, &code, 1_700_000_030), step); // +1 step skew
    assert_eq!(totp_code_step(&secret, "000000", 1_700_000_999), None);
    assert_eq!(totp_code_step(&secret, "bad", 1_700_000_000), None);

    let codes = generate_backup_codes("user-1", "secret-1");
    assert_eq!(codes.len(), BACKUP_CODE_SET_SIZE);
    assert_eq!(
        hash_backup_code(&codes[0].0, "user-1", "secret-1"),
        codes[0].1
    );
    assert_eq!(generate_opaque_token().len(), 64);

    // Additional edge branches: parse_cookie_header, CredentialGuard arrays/objects/all_present ok,
    // TOTP invalid secret, JWT expired / nbf / zero TTL defaults / bad signature / typed mismatch / missing iat
    let cookies = parse_cookie_header("a=1; ; b=2=3; =empty");
    assert_eq!(cookies.get("a").map(String::as_str), Some("1"));
    assert_eq!(cookies.get("b").map(String::as_str), Some("2=3"));
    assert!(!CredentialGuard::is_present_value(Some(
        &serde_json::json!([])
    )));
    assert!(CredentialGuard::is_present_value(Some(&serde_json::json!(
        [1]
    ))));
    assert!(!CredentialGuard::is_present_value(Some(
        &serde_json::json!({})
    )));
    assert!(CredentialGuard::is_present_value(Some(
        &serde_json::json!({"k":1})
    )));
    CredentialGuard::assert_all_present(&[(&a, "A", None)])?;
    assert!(generate_totp_code("!!!bad-base32!!!", 100).is_err());

    let key = TokenSigningKey::from_encryption_secret(Some("strong-secret-edge-test"));
    let base_t = Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .ok_or("ts")?;
    assert!(
        JsonWebToken::decode_json_payload(&key, "not.a.jwt", DecodeOptions::default()).is_err()
    );
    let uid = Uuid::new_v4().to_string();
    let sid = Uuid::new_v4().to_string();
    let pid = Uuid::new_v4().to_string();
    // Zero TTL falls back to default 15m / 30d
    let t_usr = JsonWebToken::sign_user_login_token(
        &key,
        &UserSessionClaims {
            user_id: uid.clone(),
            email: "e@example.com".to_string(),
            name: "E".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: sid.clone(),
            signed_in_at: None,
            last_active_at: None,
        },
        0,
        Some(base_t),
    )?;
    // Expired check
    assert!(JsonWebToken::verify_for_purpose(
        &key,
        &t_usr,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(base_t + chrono::Duration::seconds(1000)),
        }
    )
    .is_err());
    // decode_typed deserialization error
    assert!(JsonWebToken::decode_typed::<ResellerClaims>(
        &key,
        &t_usr,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions {
            accept_expired: false,
            now: Some(base_t)
        }
    )
    .is_err());

    // nbf in future rejected
    let mut nbf_map = Map::new();
    nbf_map.insert("nbf".to_string(), Value::from(base_t.timestamp() + 300));
    let nbf_tok = JsonWebToken::sign_json_payload(&key, nbf_map, 600, Some(base_t))?;
    assert!(JsonWebToken::decode_json_payload(
        &key,
        &nbf_tok,
        DecodeOptions {
            accept_expired: false,
            now: Some(base_t)
        }
    )
    .is_err());

    // Other 0-TTL fallbacks + sso explicit ttl
    let _ = JsonWebToken::sign_sso_token(
        &key,
        &SsoSignInClaims {
            user_id: uid.clone(),
            email: "e@example.com".to_string(),
            project_id: Some(pid.clone()),
            name: "E".to_string(),
            is_master_admin: false,
            is_general_login: false,
            sso_provider_type: Some("project".to_string()),
            sso_provider_id: Some(pid.clone()),
        },
        Some(300),
        Some(base_t),
    )?;
    let _ = JsonWebToken::sign_status_page_session_token(
        &key,
        &StatusPageSessionClaims {
            user_id: uid.clone(),
            email: "e@example.com".to_string(),
            status_page_id: pid.clone(),
            session_id: sid.clone(),
        },
        0,
        Some(base_t),
    )?;
    let _ = JsonWebToken::sign_dashboard_private_user_token(
        &key,
        &DashboardPrivateUserSessionClaims {
            user_id: uid.clone(),
            dashboard_id: pid.clone(),
            session_id: sid.clone(),
        },
        JsonWebTokenPurpose::DashboardPrivateUserSession,
        0,
        Some(base_t),
    )?;
    let _ = JsonWebToken::sign_form_private_user_token(
        &key,
        &FormPrivateUserSessionClaims {
            user_id: uid,
            form_id: pid,
            session_id: sid,
        },
        JsonWebTokenPurpose::FormPrivateUserSession,
        0,
        Some(base_t),
    )?;
    assert!(!lives_at_most(&Map::new(), 900));

    Ok(())
}
