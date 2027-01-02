//! What the PostgreSQL store reads as Node reads it beyond a row's own
//! columns (#13896) - the address a page is linked at, the server's
//! sign-in settings, a session's provider sign-out, a login code Node's
//! sign-in left - and the IDs Node's tables cannot hold, which it refuses
//! to write.

use ou_auth::identity_provider_sign_out::OidcSessionSignIn;
use ou_auth::pg_store::{PgIdentityStore, IDENTITY_STORE_UNAVAILABLE_MESSAGE};
use ou_auth::request_origin::SignedInFrom;
use ou_auth::router::{
    CreateSessionInput, IdentityStore, OidcProviderConfig, PrivateResourceConfig,
    PrivateResourceKind, PrivateSessionClient, PrivateSsoBinding, PrivateSsoMethod,
    PrivateUserRecord, SamlProviderConfig, SamlSessionSignIn, UserRecord,
};
use ou_auth::saml::{GlobalSsoAttachment, SamlNameId};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use ou_testkit::or_skip;
use ou_wire::pagination::LIMIT_PER_PROJECT;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HOST: &str = "oneuptime.example.com";
const SECRET: &str = "pg-store-reads-secret";

fn config() -> AuthConfig {
    AuthConfig::new(HOST, HttpProtocol::Http, SECRET)
}

fn page(kind: PrivateResourceKind, id: &str) -> PrivateResourceConfig {
    PrivateResourceConfig {
        kind,
        resource_id: id.to_string(),
        project_id: id.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: String::new(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: false,
    }
}

async fn address(
    store: &PgIdentityStore,
    kind: PrivateResourceKind,
    id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let found = store.find_private_resource(kind, id).await?;
    Ok(found.ok_or("no such page")?.public_url)
}

/// Node's `UsableCustomDomain`: a page is linked at its newest domain with a
/// certificate in, else at one with its own certificate and its name
/// pointing here, else - on a server that orders no certificates itself - at
/// one whose name points here, over the server's protocol; else at the
/// server's own address for it.
#[tokio::test]
async fn a_page_is_linked_at_the_domain_node_links_it_at() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let ordering =
        PgIdentityStore::new(pool.clone(), &config()).with_free_custom_domain_certificates(true);
    let status_page = Uuid::new_v4().to_string();
    let kind = PrivateResourceKind::StatusPage;
    store
        .seed_private_resource(&page(kind, &status_page))
        .await?;
    let own = format!("http://{HOST}/status-page/{status_page}");
    assert_eq!(address(&store, kind, &status_page).await?, own);

    let steps = [
        (
            "unverified.example.com",
            (false, false, false),
            own.clone(),
            own.clone(),
        ),
        (
            "cname.example.com",
            (false, false, true),
            "http://cname.example.com".to_string(),
            own.clone(),
        ),
        (
            "own-certificate.example.com",
            (false, true, true),
            "https://own-certificate.example.com".to_string(),
            "https://own-certificate.example.com".to_string(),
        ),
        (
            "ssl.example.com",
            (true, false, false),
            "https://ssl.example.com".to_string(),
            "https://ssl.example.com".to_string(),
        ),
        (
            "newer-ssl.example.com",
            (true, false, true),
            "https://newer-ssl.example.com".to_string(),
            "https://newer-ssl.example.com".to_string(),
        ),
    ];
    for (domain, state, linked, linked_when_ordering) in steps {
        store
            .seed_custom_domain(kind, &status_page, domain, state)
            .await?;
        assert_eq!(
            address(&store, kind, &status_page).await?,
            linked,
            "{domain}"
        );
        assert_eq!(
            address(&ordering, kind, &status_page).await?,
            linked_when_ordering,
            "{domain}"
        );
    }

    // A dashboard's and a form's own addresses, and a dashboard's domain.
    let dashboard = Uuid::new_v4().to_string();
    let kind = PrivateResourceKind::Dashboard;
    store.seed_private_resource(&page(kind, &dashboard)).await?;
    let own = format!("http://{HOST}/public-dashboard/{dashboard}");
    assert_eq!(address(&store, kind, &dashboard).await?, own);
    store
        .seed_custom_domain(kind, &dashboard, "dash.example.com", (true, false, true))
        .await?;
    assert_eq!(
        address(&store, kind, &dashboard).await?,
        "https://dash.example.com"
    );
    let form = Uuid::new_v4().to_string();
    let kind = PrivateResourceKind::Form;
    store.seed_private_resource(&page(kind, &form)).await?;
    let share_key: Uuid = sqlx::query_scalar(r#"SELECT "shareKey" FROM "Form" WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&form)?)
        .fetch_one(&pool)
        .await?;
    let own = format!("http://{HOST}/accounts/form/{share_key}");
    assert_eq!(address(&store, kind, &form).await?, own);
    store
        .seed_custom_domain(kind, &form, "form.example.com", (false, false, true))
        .await?;
    assert_eq!(
        address(&store, kind, &form).await?,
        "http://form.example.com"
    );
    Ok(())
}

/// A form that takes no more submissions still signs people in, for the requests it took, until
/// its follow-ups are off too.
#[tokio::test]
async fn a_form_signs_people_in_while_there_is_something_to_open() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let form = Uuid::new_v4().to_string();
    let kind = PrivateResourceKind::Form;
    store.seed_private_resource(&page(kind, &form)).await?;
    for (takes_submissions, has_follow_ups, signs_in) in [
        (true, true, true),
        (true, false, true),
        (false, true, true),
        (false, false, false),
    ] {
        sqlx::query(r#"UPDATE "Form" SET "isEnabled" = $1, "enableFollowUps" = $2"#)
            .bind(takes_submissions)
            .bind(has_follow_ups)
            .execute(&pool)
            .await?;
        let found = store.find_private_resource(kind, &form).await?;
        let of = format!("submissions: {takes_submissions}, follow-ups: {has_follow_ups}");
        assert_eq!(found.is_some(), signs_in, "{of}");
    }
    Ok(())
}

/// The server's sign-in settings are `GlobalConfig`'s, read as unset when
/// it has no row; the first sign-up's token is the one the server was set
/// up with (`FirstAdminSetupToken`), which no table keeps.
#[tokio::test]
async fn settings_are_read_as_node_reads_them() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config())
        .with_first_account_setup_token(Some("set-up-with-this".to_string()));
    // As a master admin's settings page writes them.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "disableSignup" = true, "requireSsoForLogin" = true,
           "requireTwoFactorAuthForMasterAdmins" = true"#,
    )
    .execute(&pool)
    .await?;
    let settings = store.get_global_settings().await?;
    assert!(settings.disable_signup && settings.is_sso_required);
    assert!(settings.require_two_factor_for_master_admins);
    assert_eq!(
        settings.first_account_setup_token.as_deref(),
        Some("set-up-with-this")
    );

    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    let settings = PgIdentityStore::new(pool, &config())
        .get_global_settings()
        .await?;
    assert!(!settings.disable_signup && !settings.is_sso_required);
    assert!(!settings.require_two_factor_for_master_admins);
    assert_eq!(settings.first_account_setup_token, None);
    Ok(())
}

/// A session Node signed in through an OpenID Connect provider keeps that
/// provider's sign-out (`OidcIdentityProviderSignOutRecord`): no SAML
/// sign-in is read from it.
#[tokio::test]
async fn an_oidc_sign_out_record_is_no_saml_sign_in() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let ada = store.upsert_user(account()).await?;
    let session = store.create_session(&ada.id, false, None, None).await?;
    set_sign_out(
        &pool,
        &session.id,
        json!({
            "providerType": "ProjectOIDC",
            "providerId": Uuid::new_v4().to_string(),
            "endSessionEndpoint": "https://idp.example.com/logout",
            "idToken": ou_crypto::encrypt("an-id-token", SECRET),
        }),
    )
    .await?;
    let read = store
        .find_session_by_id(&session.id)
        .await?
        .ok_or("no session")?;
    assert!(read.saml_sign_in.is_none());
    Ok(())
}

/// A session Node's private sign-in keeps as a one-time login code
/// (`additionalInfo` marked with its kind's `LOGIN_CODE_PURPOSE_KEY`) is no
/// session to renew (`isLoginCodeSession`); another kind's mark is not its.
#[tokio::test]
async fn a_login_code_node_left_is_no_session_to_renew() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let marks = [
        (
            PrivateResourceKind::StatusPage,
            "StatusPagePrivateUserSession",
            "oneuptimeStatusPageSessionPurpose",
        ),
        (
            PrivateResourceKind::Dashboard,
            "DashboardPrivateUserSession",
            "oneuptimePrivateUserSessionPurpose",
        ),
        (
            PrivateResourceKind::Form,
            "FormPrivateUserSession",
            "oneuptimePrivateUserSessionPurpose",
        ),
    ];
    for (kind, sessions, key) in marks {
        let resource = Uuid::new_v4().to_string();
        store.seed_private_resource(&page(kind, &resource)).await?;
        let visitor = store
            .upsert_private_user(PrivateUserRecord {
                id: Uuid::new_v4().to_string(),
                kind,
                resource_id: resource.clone(),
                project_id: resource.clone(),
                email: "ada@example.com".to_string(),
                password_hash: String::new(),
                password_salt: None,
                reset_password_token: None,
                reset_password_expires_at: None,
                magic_link_token: None,
                magic_link_expires_at: None,
            })
            .await?;
        let mark = |session: &str, key: &str| {
            let sql = format!(r#"UPDATE "{sessions}" SET "additionalInfo" = $2 WHERE "_id" = $1"#);
            let session = Uuid::parse_str(session);
            let info = json!({ key: "login-code" });
            let pool = pool.clone();
            async move {
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(session?)
                    .bind(info)
                    .execute(&pool)
                    .await?;
                Ok::<_, Box<dyn std::error::Error>>(())
            }
        };
        let code = store
            .create_private_session(kind, &resource, &visitor.id)
            .await?;
        mark(&code.id, key).await?;
        let found = store
            .find_live_private_session(kind, &code.refresh_token)
            .await?;
        assert!(found.is_none(), "{kind:?}");

        let other_key = if key == marks[0].2 {
            marks[1].2
        } else {
            marks[0].2
        };
        let session = store
            .create_private_session(kind, &resource, &visitor.id)
            .await?;
        mark(&session.id, other_key).await?;
        let found = store
            .find_live_private_session(kind, &session.refresh_token)
            .await?;
        assert_eq!(found.map(|found| found.id), Some(session.id), "{kind:?}");
    }
    Ok(())
}

/// A Name ID without a format or qualifiers.
fn named(value: &str) -> SamlNameId {
    SamlNameId {
        value: value.to_string(),
        format: None,
        name_qualifier: None,
        sp_name_qualifier: None,
    }
}

/// A SAML sign-in's record as Node keeps it (#17222): the Name ID and the session index
/// encrypted, the name's format and qualifiers as they are. What no sign-out request can carry
/// back is left out, and without a Name ID there is no record.
#[tokio::test]
async fn a_saml_sign_out_record_is_kept_and_read_as_node_does() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let ada = store.upsert_user(account()).await?;
    let session = store.create_session(&ada.id, false, None, None).await?;
    let provider = Uuid::new_v4().to_string();
    let name = SamlNameId {
        format: Some("urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress".to_string()),
        name_qualifier: Some("https://idp.example.com".to_string()),
        sp_name_qualifier: Some("http://oneuptime.test".to_string()),
        ..named("ann@example.com")
    };
    let sealed = |value: &str| ou_crypto::encrypt(value, SECRET);
    let node = json!({
        "providerType": "ProjectSSO",
        "providerId": provider,
        "nameId": sealed("ann@example.com"),
        "nameIdFormat": name.format,
        "nameIdNameQualifier": name.name_qualifier,
        "nameIdSpNameQualifier": name.sp_name_qualifier,
        "sessionIndex": sealed("_si_1"),
    });
    set_sign_out(&pool, &session.id, node.clone()).await?;
    let read = || async {
        let session = store.find_session_by_id(&session.id).await?;
        Ok::<_, AuthError>(session.and_then(|session| session.saml_sign_in))
    };
    let kept = read().await?.ok_or("no sign-in")?;
    assert_eq!(kept.provider_id, provider);
    assert_eq!(kept.name_id, name);
    assert_eq!(kept.session_index.as_deref(), Some("_si_1"));

    store
        .record_session_saml_sign_in(&session.id, kept.clone())
        .await?;
    assert_eq!(read().await?, Some(kept.clone()));
    let mut row: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "identityProviderSignOut" FROM "UserSession""#)
            .fetch_one(&pool)
            .await?;
    for field in ["nameId", "sessionIndex"] {
        let kept = row[field].as_str().ok_or("not kept")?;
        assert!(kept != "ann@example.com" && kept != "_si_1", "{field}");
        row[field] = node[field].clone();
    }
    assert_eq!(row, node);

    let too_long = "f".repeat(1025);
    for odd in [too_long.as_str(), " spaces ", "", "\u{1}"] {
        let name_id = |value: &str| SamlNameId {
            format: Some(odd.to_string()),
            ..named(value)
        };
        let read = |value: &str| SamlSessionSignIn::read("ProjectSSO", "id", name_id(value), None);
        let kept = read("ann@example.com").ok_or("no sign-in")?;
        assert_eq!(kept.name_id, named("ann@example.com"));
        assert_eq!(read(odd), None);
    }
    Ok(())
}

async fn set_sign_out(pool: &PgPool, session: &str, record: serde_json::Value) -> TestResult {
    sqlx::query(r#"UPDATE "UserSession" SET "identityProviderSignOut" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(session)?)
        .bind(record)
        .execute(pool)
        .await?;
    Ok(())
}

fn account() -> UserRecord {
    UserRecord {
        id: Uuid::new_v4().to_string(),
        email: "ada@example.com".to_string(),
        name: "Ada Lovelace".to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: String::new(),
        password_salt: None,
        is_password_generated: false,
        is_email_verified: true,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    }
}

/// Where an account was signed in to from, as its sessions keep it: each browser and place once,
/// those of a session that has ended and of one from before places were kept among them, and
/// nothing of another account's.
#[tokio::test]
async fn an_account_was_signed_in_to_from_where_its_sessions_say() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let ada = store.upsert_user(account()).await?;
    let grace = UserRecord {
        email: "grace@example.com".to_string(),
        ..account()
    };
    let grace = store.upsert_user(grace).await?;
    assert!(store.signed_in_from(&ada.id).await?.is_empty());
    let berlin = json!({ "signInMethod": "Password", "signInLocation": "Berlin, Germany" });
    for (user, browser, info, has_ended) in [
        (&ada, Some("Firefox"), Some(berlin.clone()), false),
        (&ada, Some("Firefox"), Some(berlin.clone()), true),
        (&ada, Some("Firefox"), None, true),
        (&ada, None, Some(json!({ "signInMethod": "SSO" })), false),
        (&grace, Some("Safari"), Some(berlin), false),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserSession" ("userId", "refreshToken", "refreshTokenExpiresAt",
               "userAgent", "additionalInfo", "isRevoked", "version")
               VALUES ($1::uuid, gen_random_uuid()::text, now(), $2, $3, $4, 1)"#,
        )
        .bind(&user.id)
        .bind(browser)
        .bind(info)
        .bind(has_ended)
        .execute(&pool)
        .await?;
    }
    let mut kept = store.signed_in_from(&ada.id).await?;
    kept.sort_by_key(|from| (from.user_agent.clone(), from.location.clone()));
    let from = |browser: Option<&str>, place: Option<&str>| SignedInFrom {
        user_agent: browser.map(str::to_string),
        location: place.map(str::to_string),
    };
    assert_eq!(
        kept,
        [
            from(None, None),
            from(Some("Firefox"), None),
            from(Some("Firefox"), Some("Berlin, Germany")),
        ]
    );
    Ok(())
}

/// Node's tables key every row by a UUID: an account, a session or backup
/// codes named otherwise are refused, and a private session of a page that
/// is not there is no session.
#[tokio::test]
async fn ids_nodes_tables_cannot_hold_are_refused() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool, &config());
    let named_otherwise = UserRecord {
        id: "ada".to_string(),
        ..account()
    };
    let refused = |outcome: Result<(), AuthError>| match outcome {
        Err(AuthError::BadData(why)) => why,
        other => format!("not refused: {other:?}"),
    };
    let account_id = "An account's ID must be a UUID.";
    assert_eq!(
        refused(store.upsert_user(named_otherwise).await.map(drop)),
        account_id
    );
    assert_eq!(
        refused(
            store
                .create_session("ada", true, None, None)
                .await
                .map(drop)
        ),
        account_id
    );
    let codes = ["a-code-hash".to_string()];
    assert_eq!(
        refused(store.add_backup_codes("ada", &codes).await),
        account_id
    );

    let ada = store.upsert_user(account()).await?;
    let missing_page = Uuid::new_v4().to_string();
    let kind = PrivateResourceKind::Dashboard;
    match store
        .create_private_session(kind, &missing_page, &ada.id)
        .await
    {
        Err(AuthError::NotFound(why)) => assert_eq!(why, "Resource not found."),
        other => return Err(format!("a session of no page: {other:?}").into()),
    }
    Ok(())
}

/// A database that cannot be reached answers no request: the store says the
/// request could not be completed right now, a 503, rather than failing it.
#[tokio::test]
async fn a_database_that_cannot_be_reached_is_unavailable() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    pool.close().await;
    match store.find_user_by_email("ada@example.com").await {
        Err(AuthError::ServiceUnavailable(why)) => {
            assert_eq!(why, IDENTITY_STORE_UNAVAILABLE_MESSAGE);
        }
        other => return Err(format!("a closed database answered {other:?}").into()),
    }
    Ok(())
}

/// Whoever is in a team or invited to one, which the sign-up page mails the link of their account
/// to while sign-up is off (#14611): a membership joined at once and one that waits both count, a
/// removed one and somebody else's do not.
#[tokio::test]
async fn whoever_is_in_a_team_or_invited_to_one_has_a_membership() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let ada = store.upsert_user(account()).await?;
    let grace = store
        .upsert_user(UserRecord {
            email: "grace@example.com".to_string(),
            ..account()
        })
        .await?;
    let [project, team] = [(); 2].map(|()| Uuid::new_v4().to_string());
    store
        .seed_project(&project, std::slice::from_ref(&team), None)
        .await?;
    assert!(!store.has_any_membership(&ada.id).await?);

    for has_joined in [true, false] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, $1::uuid, $2::uuid, $3::uuid, $4)"#,
        )
        .bind(&project)
        .bind(&team)
        .bind(&ada.id)
        .bind(has_joined)
        .execute(&pool)
        .await?;
        assert!(store.has_any_membership(&ada.id).await?, "{has_joined}");
        assert!(!store.has_any_membership(&grace.id).await?);

        sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = now()"#)
            .execute(&pool)
            .await?;
        assert!(!store.has_any_membership(&ada.id).await?, "{has_joined}");
    }
    assert!(!store.has_any_membership("nobody").await?);
    Ok(())
}

/// A project that a provider of the server's own is attached to with teams of another project is
/// named with how many they are: not its own teams, nor one that was deleted, nor an attachment
/// that is off.
#[tokio::test]
async fn the_attached_projects_with_teams_of_another_project_are_found() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let ids: Vec<String> = (0..7).map(|_| Uuid::new_v4().to_string()).collect();
    let [ours, theirs, off, own_team, their_team, their_second, deleted] = ids.as_slice() else {
        return Err("seven ids".into());
    };
    let of_theirs = [their_team, their_second, deleted].map(String::clone);
    store
        .seed_project(ours, std::slice::from_ref(own_team), None)
        .await?;
    store.seed_project(theirs, &of_theirs, None).await?;
    let attached = |project_id: &String, is_enabled, teams: &[&String]| GlobalSsoAttachment {
        project_id: project_id.clone(),
        is_enabled,
        valid_team_ids: teams.iter().map(|team| team.to_string()).collect(),
    };
    let saml = Uuid::new_v4().to_string();
    store
        .seed_saml_provider(&SamlProviderConfig {
            id: saml.clone(),
            owner_id: None,
            name: "Okta".to_string(),
            description: "Our staff".to_string(),
            is_enabled: true,
            sign_on_url: "https://idp.example.com/sso".to_string(),
            sign_out_url: None,
            sign_out_of_identity_provider: false,
            issuer_url: "https://idp.example.com".to_string(),
            public_certificate_pem: "certificate".to_string(),
            signature_method: None,
            digest_method: None,
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            global_attachments: vec![
                attached(ours, true, &[own_team, their_team, their_second, deleted]),
                attached(theirs, true, &[their_team]),
                attached(off, false, &[their_team]),
            ],
        })
        .await?;
    sqlx::query(r#"UPDATE "Team" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(deleted)?)
        .execute(&pool)
        .await?;

    let found = store.teams_of_other_projects("GlobalSSO", &saml).await?;
    assert_eq!(found, [(ours.clone(), 2)]);
    // The other kind of provider has no attachment by that id, and a project's has none at all.
    for provider_type in ["GlobalOIDC", "ProjectSSO"] {
        let found = store.teams_of_other_projects(provider_type, &saml).await?;
        assert!(found.is_empty(), "{provider_type}: {found:?}");
    }
    Ok(())
}

/// `#14332`: Private sessions minted via SAML/OIDC record their provider binding in PG
/// (`*SsoId` / `*OidcId`) and are immediately invalidated & revoked when the provider is
/// disabled, soft-deleted, or has `signInsEndedAt` after session creation; password
/// sessions are invalidated & revoked when the resource switches to SSO-only.
#[tokio::test]
async fn private_sso_session_binding_enforces_provider_lifecycle_and_sso_only_in_pg() -> TestResult
{
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let kind = PrivateResourceKind::StatusPage;
    let sp_id = Uuid::new_v4().to_string();
    store.seed_private_resource(&page(kind, &sp_id)).await?;

    let visitor = store
        .upsert_private_user(PrivateUserRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            resource_id: sp_id.clone(),
            project_id: sp_id.clone(),
            email: "sso-visitor@example.com".to_string(),
            password_hash: String::new(),
            password_salt: None,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;

    let saml_id = Uuid::new_v4().to_string();
    store
        .seed_saml_provider(&SamlProviderConfig {
            id: saml_id.clone(),
            owner_id: Some(sp_id.clone()),
            name: "Corp SAML".to_string(),
            description: "SAML provider".to_string(),
            is_enabled: true,
            sign_on_url: "https://idp.example.com/sso".to_string(),
            sign_out_url: None,
            sign_out_of_identity_provider: false,
            issuer_url: "https://idp.example.com".to_string(),
            public_certificate_pem: "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----"
                .to_string(),
            signature_method: None,
            digest_method: None,
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            global_attachments: Vec::new(),
        })
        .await?;

    let oidc_id = Uuid::new_v4().to_string();
    store
        .seed_oidc_provider(&OidcProviderConfig {
            id: oidc_id.clone(),
            owner_id: Some(sp_id.clone()),
            name: "Corp OIDC".to_string(),
            description: "OIDC provider".to_string(),
            is_enabled: true,
            discovery_url: "https://idp.example.com/.well-known/openid-configuration".to_string(),
            issuer_url: "https://idp.example.com".to_string(),
            authorization_endpoint: "https://idp.example.com/authorize".to_string(),
            client_id: "client-id".to_string(),
            client_secret: "client-secret".to_string(),
            scopes: "openid email profile".to_string(),
            email_claim: "email".to_string(),
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            global_attachments: Vec::new(),
            sign_out_of_identity_provider: false,
        })
        .await?;

    // 1. SAML session persists statusPageSsoId and invalidates when signInsEndedAt > createdAt.
    let saml_binding = PrivateSsoBinding {
        method: PrivateSsoMethod::Saml,
        provider_id: saml_id.clone(),
    };
    let saml_sess = store
        .create_private_session_with_sso(kind, &sp_id, &visitor.id, Some(saml_binding.clone()))
        .await?;
    assert_eq!(saml_sess.sso_binding, Some(saml_binding.clone()));
    assert!(
        store
            .find_live_private_session(kind, &saml_sess.refresh_token)
            .await?
            .is_some(),
        "live SAML session should be accepted while provider is enabled"
    );

    sqlx::query(
        r#"UPDATE "StatusPageSSO" SET "signInsEndedAt" = now() + interval '1 minute' WHERE "_id" = $1::uuid"#,
    )
    .bind(&saml_id)
    .execute(&pool)
    .await?;
    assert!(
        store
            .find_live_private_session(kind, &saml_sess.refresh_token)
            .await?
            .is_none(),
        "SAML session created before signInsEndedAt must be rejected"
    );
    let revoked_flag: bool = sqlx::query_scalar(
        r#"SELECT "isRevoked" FROM "StatusPagePrivateUserSession" WHERE "_id" = $1::uuid"#,
    )
    .bind(&saml_sess.id)
    .fetch_one(&pool)
    .await?;
    assert!(revoked_flag, "rejected SAML session must be marked revoked");

    // 2. Disabling SAML provider rejects renew_private_session too.
    sqlx::query(
        r#"UPDATE "StatusPageSSO" SET "signInsEndedAt" = NULL, "isEnabled" = true WHERE "_id" = $1::uuid"#,
    )
    .bind(&saml_id)
    .execute(&pool)
    .await?;
    let saml_sess2 = store
        .create_private_session_with_sso(kind, &sp_id, &visitor.id, Some(saml_binding))
        .await?;
    sqlx::query(r#"UPDATE "StatusPageSSO" SET "isEnabled" = false WHERE "_id" = $1::uuid"#)
        .bind(&saml_id)
        .execute(&pool)
        .await?;
    assert!(
        store
            .renew_private_session(
                kind,
                &saml_sess2.id,
                &saml_sess2.refresh_token,
                &PrivateSessionClient::default()
            )
            .await?
            .is_none(),
        "disabled SAML provider must reject renewal"
    );

    // 3. Soft-deleting OIDC provider invalidates its bound sessions.
    let oidc_binding = PrivateSsoBinding {
        method: PrivateSsoMethod::Oidc,
        provider_id: oidc_id.clone(),
    };
    let oidc_sess = store
        .create_private_session_with_sso(kind, &sp_id, &visitor.id, Some(oidc_binding))
        .await?;
    assert!(store
        .find_live_private_session(kind, &oidc_sess.refresh_token)
        .await?
        .is_some());
    sqlx::query(r#"UPDATE "StatusPageOIDC" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#)
        .bind(&oidc_id)
        .execute(&pool)
        .await?;
    assert!(
        store
            .find_live_private_session(kind, &oidc_sess.refresh_token)
            .await?
            .is_none(),
        "soft-deleted OIDC provider must invalidate session"
    );

    // 4. Switching StatusPage to SSO-only invalidates existing password (non-SSO) sessions.
    let pw_sess = store
        .create_private_session(kind, &sp_id, &visitor.id)
        .await?;
    assert!(store
        .find_live_private_session(kind, &pw_sess.refresh_token)
        .await?
        .is_some());
    sqlx::query(
        r#"UPDATE "StatusPage" SET "requireSsoForLogin" = true, "enableMagicLinkLogin" = true WHERE "_id" = $1::uuid"#,
    )
    .bind(&sp_id)
    .execute(&pool)
    .await?;
    assert!(
        store
            .find_live_private_session(kind, &pw_sess.refresh_token)
            .await?
            .is_none(),
        "a session no provider signed in must end when the page asks for single sign-on, its emailed links on or not"
    );
    Ok(())
}

/// Whoever may not open a page for its allow list does not sign in to it either. One of blank
/// lines is in force on a status page and a dashboard, where it lets nobody in, and is no list
/// on a form.
#[tokio::test]
async fn an_allow_list_of_blank_lines_keeps_everybody_from_signing_in() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    for (kind, table, lets_in) in [
        (PrivateResourceKind::StatusPage, "StatusPage", false),
        (PrivateResourceKind::Dashboard, "Dashboard", false),
        (PrivateResourceKind::Form, "Form", true),
    ] {
        let id = Uuid::new_v4().to_string();
        store.seed_private_resource(&page(kind, &id)).await?;
        for (stored, is_open) in [("\n", lets_in), (" \r\n\t", lets_in), ("", true)] {
            let sql = format!(r#"UPDATE "{table}" SET "ipWhitelist" = $2 WHERE "_id" = $1::uuid"#);
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(&id)
                .bind(stored)
                .execute(&pool)
                .await?;
            let found = store.find_private_resource_details(kind, &id).await?;
            let listed = found.ok_or("no such page")?.ip_allowlist;
            assert_eq!(
                ou_security::ip_allowlist_allows(&listed, Some("203.0.113.7")),
                is_open,
                "{kind:?} {stored:?}"
            );
        }
    }
    Ok(())
}

/// The installation's SAML signing key (Node's `InstanceSamlSigningKeyService`): made and kept
/// by whichever server asks first, its private key encrypted, and the same key read by every
/// server after; a row whose certificate is not of its key is refused, not signed with.
#[tokio::test]
async fn the_installations_saml_signing_key_is_made_once_and_kept() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let one = PgIdentityStore::new(pool.clone(), &config());
    let other = PgIdentityStore::new(pool.clone(), &config());
    let (made, read) = tokio::join!(
        one.instance_saml_signing_key(),
        other.instance_saml_signing_key()
    );
    let (made, read) = (made?.ok_or("no key")?, read?.ok_or("no key")?);
    assert_eq!(made.certificate_pem, read.certificate_pem);
    assert_eq!(made.private_key_pem, read.private_key_pem);
    assert!(made.is_certificate_of_key());
    let rows: Vec<String> =
        sqlx::query_scalar(r#"SELECT "privateKey" FROM "InstanceSamlSigningKey""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(rows.len(), 1);
    assert!(
        !rows[0].contains("PRIVATE KEY"),
        "the private key is kept encrypted"
    );

    let stranger = ou_auth::saml::SamlSigningKey::generate("Somebody Else")?;
    sqlx::query(r#"UPDATE "InstanceSamlSigningKey" SET "certificate" = $1"#)
        .bind(&stranger.certificate_pem)
        .execute(&pool)
        .await?;
    let refused = PgIdentityStore::new(pool, &config())
        .instance_saml_signing_key()
        .await;
    assert!(
        matches!(
            &refused,
            Err(AuthError::ServiceUnavailable(said))
                if said == ou_auth::saml::UNUSABLE_SAML_SIGNING_KEY_MESSAGE
        ),
        "{refused:?}"
    );
    Ok(())
}

/// A status page's "Sign readers out after" (Node's `capRefreshTokenExpiry` and the refresh's
/// `doesSignInStillCount`): a reader's session is made and renewed no further than its end, and
/// one past it is ended rather than renewed.
#[tokio::test]
async fn a_readers_session_lasts_no_longer_than_its_page_says() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let kind = PrivateResourceKind::StatusPage;
    let sp_id = Uuid::new_v4().to_string();
    store.seed_private_resource(&page(kind, &sp_id)).await?;
    sqlx::query(
        r#"UPDATE "StatusPage" SET "privateUserSessionLengthInHours" = 1 WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&sp_id)?)
    .execute(&pool)
    .await?;
    let reader = store
        .upsert_private_user(PrivateUserRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            resource_id: sp_id.clone(),
            project_id: sp_id.clone(),
            email: "reader@example.com".to_string(),
            password_hash: String::new(),
            password_salt: None,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let in_an_hour = chrono::Utc::now() + chrono::Duration::minutes(61);
    let session = store
        .create_private_session(kind, &sp_id, &reader.id)
        .await?;
    assert!(session.expires_at <= in_an_hour, "{}", session.expires_at);
    let token = &session.refresh_token;
    let renewed = store
        .renew_private_session(kind, &session.id, token, &PrivateSessionClient::default())
        .await?
        .ok_or("renewed")?;
    assert!(renewed.expires_at <= in_an_hour, "{}", renewed.expires_at);

    // The token that was replaced names the session for a day at most.
    let again = store.find_live_private_session(kind, token).await?;
    assert_eq!(again.map(|again| again.id), Some(session.id.clone()));
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUserSession" SET "updatedAt" = now() - interval '25 hours'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&session.id)?)
    .execute(&pool)
    .await?;
    let again = store.find_live_private_session(kind, token).await?;
    assert!(again.is_none());
    let token = &renewed.refresh_token;

    // Signed in two hours ago: past the page's hour, so it ends instead of renewing.
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUserSession" SET "createdAt" = now() - interval '2 hours'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&session.id)?)
    .execute(&pool)
    .await?;
    assert!(store
        .renew_private_session(kind, &session.id, token, &PrivateSessionClient::default())
        .await?
        .is_none());
    let (revoked, reason): (bool, Option<String>) = sqlx::query_as(
        r#"SELECT "isRevoked", "revokedReason" FROM "StatusPagePrivateUserSession" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&session.id)?)
    .fetch_one(&pool)
    .await?;
    assert!(revoked);
    assert_eq!(
        reason.as_deref(),
        Some(ou_auth::pg_store::SIGN_IN_NO_LONGER_ACCEPTED_REASON)
    );
    Ok(())
}

/// During `ENCRYPTION_SECRET` rotation (`ENCRYPTION_SECRET_PREVIOUS`), `PgIdentityStore`
/// decrypts OIDC client secrets, IdP SLO state (`nameId`, `sessionIndex`, `idToken`), and
/// the installation SAML signing key encrypted under the previous secret, while still failing
/// closed if the previous secret is absent (#16533).
#[tokio::test]
async fn rotated_encryption_secret_decrypts_oidc_slo_and_saml_signing_key() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let old_secret = "old-rotation-secret-16533";
    let new_secret = "new-rotation-secret-16533";

    let old_cfg = AuthConfig::new(HOST, HttpProtocol::Http, old_secret);
    let old_store = PgIdentityStore::new(pool.clone(), &old_cfg);

    // 1. Installation SAML signing key created and encrypted under `old_secret`.
    let original_key = old_store
        .instance_saml_signing_key()
        .await?
        .ok_or("expected generated signing key")?;

    // 2. Global OIDC provider whose `clientSecret` was encrypted under `old_secret`.
    let oidc_id = Uuid::new_v4();
    let encrypted_client_secret = ou_crypto::encrypt("rotated-oidc-secret-value", old_secret);
    sqlx::query(
        r#"INSERT INTO "GlobalOIDC"
           ("_id", "version", "name", "description", "discoveryURL", "issuerURL", "clientId",
            "clientSecret", "scopes", "emailClaimName", "nameClaimName", "isEnabled")
           VALUES ($1, 1, 'Rotated OIDC', 'Rotated desc',
                   'https://idp.example.com/.well-known/openid-configuration',
                   'https://idp.example.com', 'cid-1', $2, 'openid email', 'email', 'name', true)"#,
    )
    .bind(oidc_id)
    .bind(&encrypted_client_secret)
    .execute(&pool)
    .await?;

    // 3. User sessions with SAML & OIDC SLO payloads encrypted under `old_secret`.
    let user_id = Uuid::new_v4();
    old_store
        .upsert_user(UserRecord {
            id: user_id.to_string(),
            email: "rotate@example.com".to_string(),
            name: "Rotate".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let saml_session = old_store
        .create_session_with_options(CreateSessionInput {
            user_id: user_id.to_string(),
            is_global_login: false,
            user_agent: None,
            ip_address: None,
            device: Default::default(),
            sign_in: None,
            origin: None,
            password_read: None,
        })
        .await?;
    old_store
        .record_session_saml_sign_in(
            &saml_session.id,
            SamlSessionSignIn::read(
                "GlobalSSO",
                &Uuid::new_v4().to_string(),
                named("urn:oasis:names:tc:SAML:rotated-nameid"),
                Some("_rotated_session_idx".to_string()),
            )
            .ok_or("no name to keep")?,
        )
        .await?;
    let oidc_session = old_store
        .create_session_with_options(CreateSessionInput {
            user_id: user_id.to_string(),
            is_global_login: false,
            user_agent: None,
            ip_address: None,
            device: Default::default(),
            sign_in: None,
            origin: None,
            password_read: None,
        })
        .await?;
    old_store
        .record_session_oidc_sign_in(
            &oidc_session.id,
            OidcSessionSignIn {
                provider_type: "GlobalOIDC".to_string(),
                provider_id: oidc_id.to_string(),
                id_token: "eyJ.rotated.idtoken".to_string(),
                end_session_endpoint: "https://idp.example.com/logout".to_string(),
            },
        )
        .await?;

    // 4. Read everything back with `new_secret` + `previous_encryption_secret = Some(old_secret)`.
    let mut rotated_cfg = AuthConfig::new(HOST, HttpProtocol::Http, new_secret);
    rotated_cfg.previous_encryption_secret = Some(old_secret.to_string());
    let rotated_store = PgIdentityStore::new(pool.clone(), &rotated_cfg);

    let rotated_key = rotated_store
        .instance_saml_signing_key()
        .await?
        .ok_or("expected rotated signing key")?;
    assert_eq!(rotated_key.private_key_pem, original_key.private_key_pem);
    assert_eq!(rotated_key.certificate_pem, original_key.certificate_pem);

    let oidc_provider = rotated_store
        .find_oidc_provider(&oidc_id.to_string())
        .await?
        .ok_or("expected OIDC provider")?;
    assert_eq!(oidc_provider.client_secret, "rotated-oidc-secret-value");

    let sessions = rotated_store
        .list_user_sessions(&user_id.to_string())
        .await?;
    let read_saml = sessions
        .iter()
        .find(|s| s.id == saml_session.id)
        .and_then(|s| s.saml_sign_in.as_ref())
        .ok_or("expected SAML SLO payload")?;
    assert_eq!(
        read_saml.name_id,
        named("urn:oasis:names:tc:SAML:rotated-nameid")
    );
    assert_eq!(
        read_saml.session_index.as_deref(),
        Some("_rotated_session_idx")
    );
    let read_oidc = sessions
        .iter()
        .find(|s| s.id == oidc_session.id)
        .and_then(|s| s.oidc_sign_in.as_ref())
        .ok_or("expected OIDC SLO payload")?;
    assert_eq!(read_oidc.id_token, "eyJ.rotated.idtoken");

    // 5. Without `previous_encryption_secret`, SAML signing key still fails closed.
    let unrotated_store =
        PgIdentityStore::new(pool, &AuthConfig::new(HOST, HttpProtocol::Http, new_secret));
    let refused = unrotated_store.instance_saml_signing_key().await;
    assert!(
        matches!(
            &refused,
            Err(AuthError::ServiceUnavailable(msg))
                if msg == ou_auth::saml::UNUSABLE_SAML_SIGNING_KEY_MESSAGE
        ),
        "expected fail-closed refusal without previous_encryption_secret: {refused:?}"
    );
    Ok(())
}

/// A sign-in page lists its providers to whoever opens it. So no more is read of them than it
/// shows, of no more of them than it lists: nothing of how they are set up, or of the teams they
/// put people in.
#[tokio::test]
async fn a_list_of_providers_reads_only_what_a_page_shows() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    let project = Uuid::new_v4().to_string();
    store.seed_project(&project, &[], None).await?;
    let oldest = "00000000-0000-4000-8000-000000000001".to_string();
    let saml = SamlProviderConfig {
        id: oldest.clone(),
        owner_id: Some(project.clone()),
        name: "Okta".to_string(),
        description: "Our staff".to_string(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: "certificate".to_string(),
        signature_method: None,
        digest_method: None,
        default_team_ids: Vec::new(),
        disable_sign_up_with_sso: false,
        global_attachments: Vec::new(),
    };
    store.seed_saml_provider(&saml).await?;
    let oidc = OidcProviderConfig {
        id: oldest.clone(),
        owner_id: Some(project.clone()),
        name: "Okta".to_string(),
        description: "Our staff".to_string(),
        is_enabled: true,
        discovery_url: "https://idp.example.com/.well-known/openid-configuration".to_string(),
        issuer_url: "https://idp.example.com".to_string(),
        authorization_endpoint: String::new(),
        client_id: "client".to_string(),
        client_secret: "secret".to_string(),
        scopes: "openid email".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: Vec::new(),
        disable_sign_up_with_sso: false,
        sign_out_of_identity_provider: false,
        global_attachments: Vec::new(),
    };
    store.seed_oidc_provider(&oidc).await?;
    let mut last = Vec::new();
    for (table, teams, set_up) in [
        ("ProjectSSO", "ProjectSsoTeam", "publicCertificate"),
        ("ProjectOIDC", "ProjectOidcTeam", "clientSecret"),
    ] {
        let copies = format!(
            r#"INSERT INTO "{table}" SELECT (jsonb_populate_record(p, jsonb_build_object(
                 '_id', gen_random_uuid(), 'createdAt', now() + n * interval '1 second'))).*
               FROM "{table}" p, generate_series(1, $1) n"#
        );
        sqlx::query(sqlx::AssertSqlSafe(copies))
            .bind(i32::try_from(LIMIT_PER_PROJECT)?)
            .execute(&pool)
            .await?;
        let by_id = format!(r#"SELECT max("_id"::text) FROM "{table}""#);
        last.push(
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(by_id))
                .fetch_one(&pool)
                .await?,
        );
        for unread in [
            format!(r#"DROP TABLE "{teams}""#),
            format!(r#"ALTER TABLE "{table}" DROP COLUMN "{set_up}""#),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(unread))
                .execute(&pool)
                .await?;
        }
    }

    let saml = store.list_scoped_saml_providers(&project).await?;
    let saml: Vec<[String; 3]> = saml
        .into_iter()
        .map(|provider| [provider.id, provider.name, provider.description])
        .collect();
    let oidc = store.list_scoped_oidc_providers(&project).await?;
    let oidc: Vec<[String; 3]> = oidc
        .into_iter()
        .map(|provider| [provider.id, provider.name, provider.description])
        .collect();
    for (listed, last) in [saml, oidc].iter().zip(&last) {
        assert_eq!(listed.len(), LIMIT_PER_PROJECT as usize);
        let shown = [oldest.as_str(), "Okta", "Our staff"];
        assert_eq!(listed[0].each_ref().map(String::as_str), shown);
        assert!(listed.iter().all(|[id, _, _]| id < last));
    }
    Ok(())
}

/// A provider's addresses kept as they were typed, without `https://`, are read completed: its
/// people are sent there.
#[tokio::test]
async fn a_providers_address_saved_without_https_is_completed() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgIdentityStore::new(pool.clone(), &config());
    // The server's, a project's, and those of a page people sign in to, which have no Sign Out URL.
    let mut owners = vec![(None, true), (Some(Uuid::new_v4().to_string()), true)];
    for kind in [
        PrivateResourceKind::StatusPage,
        PrivateResourceKind::Dashboard,
        PrivateResourceKind::Form,
    ] {
        let id = Uuid::new_v4().to_string();
        store.seed_private_resource(&page(kind, &id)).await?;
        owners.push((Some(id), false));
    }
    for (owner, has_sign_out_url) in owners {
        let saml = SamlProviderConfig {
            id: Uuid::new_v4().to_string(),
            owner_id: owner.clone(),
            name: "Okta".to_string(),
            description: "Our staff".to_string(),
            is_enabled: true,
            sign_on_url: "idp.example.com/sso?app=1".to_string(),
            sign_out_url: Some("idp.example.com/slo".to_string()),
            sign_out_of_identity_provider: true,
            issuer_url: "https://idp.example.com".to_string(),
            public_certificate_pem: "certificate".to_string(),
            signature_method: None,
            digest_method: None,
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            global_attachments: Vec::new(),
        };
        store.seed_saml_provider(&saml).await?;
        let read = store.find_saml_provider(&saml.id).await?.ok_or("no SAML")?;
        assert_eq!(read.sign_on_url, "https://idp.example.com/sso?app=1");
        assert_eq!(
            read.sign_out_url.as_deref(),
            has_sign_out_url.then_some("https://idp.example.com/slo"),
            "{owner:?}"
        );
        let oidc = OidcProviderConfig {
            id: Uuid::new_v4().to_string(),
            owner_id: owner,
            name: "Entra".to_string(),
            description: "Our staff".to_string(),
            is_enabled: true,
            discovery_url: "idp.example.com/.well-known/openid-configuration".to_string(),
            issuer_url: "https://idp.example.com".to_string(),
            authorization_endpoint: String::new(),
            client_id: "client".to_string(),
            client_secret: "secret".to_string(),
            scopes: "openid email".to_string(),
            email_claim: "email".to_string(),
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            sign_out_of_identity_provider: false,
            global_attachments: Vec::new(),
        };
        store.seed_oidc_provider(&oidc).await?;
        let read = store.find_oidc_provider(&oidc.id).await?.ok_or("no OIDC")?;
        assert_eq!(
            read.discovery_url,
            "https://idp.example.com/.well-known/openid-configuration"
        );
    }
    Ok(())
}
